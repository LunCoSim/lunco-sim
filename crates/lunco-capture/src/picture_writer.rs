//! The thread that writes the pictures of an offline take.
//!
//! The recorder hands over what the graphics card returned and goes on. This
//! owner converts the pictures and writes them, in the order they were handed
//! over, into a PNG directory or an `ffmpeg` process for each output. The
//! recorder bounds how many may be unwritten, so a slow encoder delays a take
//! and never drops, reorders or changes a picture.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use crate::screenshot::{OfflineVideoEncoder, OfflineVideoPreset, OfflineVideoSettings, save_png};

/// A picture as the graphics card returned it.
#[derive(Debug)]
pub(crate) struct RawPicture {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    /// Bytes of the pixels of a row, and from one row to the next.
    pub row: usize,
    pub stride: usize,
}

impl RawPicture {
    pub(crate) fn from_image(image: Image) -> Result<Self, String> {
        use bevy::image::TextureFormatPixelInfo;
        let (width, height, format) = (
            image.width(),
            image.height(),
            image.texture_descriptor.format,
        );
        let pixel = format
            .pixel_size()
            .map_err(|_| format!("a picture of format {format:?} has no pixel size"))?;
        let row = width as usize * pixel;
        let data = image.data.ok_or("a picture arrived without its pixels")?;
        Ok(Self {
            data,
            width,
            height,
            format,
            row,
            stride: row,
        })
    }

    fn rows(&self) -> impl Iterator<Item = &[u8]> {
        self.data
            .chunks(self.stride)
            .take(self.height as usize)
            .map(|row| &row[..self.row])
    }

    /// The name `ffmpeg` has for these pixels, when it can read them as they are.
    fn ffmpeg_pixels(&self) -> Option<&'static str> {
        match self.format {
            TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => Some("rgba"),
            TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb => Some("bgra"),
            _ => None,
        }
    }

    fn decoded(self) -> Result<image::DynamicImage, String> {
        let data = if self.stride == self.row {
            let mut data = self.data;
            data.truncate(self.row * self.height as usize);
            data
        } else {
            self.rows().collect::<Vec<_>>().concat()
        };
        Image::new(
            Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            data,
            self.format,
            RenderAssetUsages::MAIN_WORLD,
        )
        .try_into_dynamic()
        .map_err(|error| format!("cannot convert the picture: {error}"))
    }

    /// The same picture with pixels that `ffmpeg` reads.
    #[cfg(not(target_arch = "wasm32"))]
    fn for_ffmpeg(self) -> Result<Self, String> {
        if self.ffmpeg_pixels().is_some() {
            return Ok(self);
        }
        let rgba = self.decoded()?.to_rgba8();
        let (width, height) = rgba.dimensions();
        let row = width as usize * 4;
        Ok(Self {
            data: rgba.into_raw(),
            width,
            height,
            format: TextureFormat::Rgba8UnormSrgb,
            row,
            stride: row,
        })
    }
}

/// What a take writes and where.
#[derive(Clone, Debug)]
pub(crate) struct TakeOutputs {
    /// A directory or a video file for each camera.
    pub paths: Vec<PathBuf>,
    pub video: bool,
    pub fps: u32,
    pub settings: OfflineVideoSettings,
    /// The `ffmpeg` to start.
    pub encoder_program: PathBuf,
}

/// The outputs of a take while they are being written.
struct Outputs {
    take: TakeOutputs,
    #[cfg(not(target_arch = "wasm32"))]
    videos: Vec<VideoSink>,
}

impl Outputs {
    fn new(take: TakeOutputs) -> Self {
        Self {
            take,
            #[cfg(not(target_arch = "wasm32"))]
            videos: Vec::new(),
        }
    }

    /// Write the image of each camera of picture `number`.
    fn write(
        &mut self,
        number: u64,
        pictures: Vec<RawPicture>,
        cost: &WriterCost,
    ) -> Result<(), String> {
        for (output, picture) in pictures.into_iter().enumerate() {
            if self.take.video {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.write_video(output, picture, cost)
                }
                #[cfg(target_arch = "wasm32")]
                Err("a browser page has no video encoder; record pictures".to_owned())
            } else {
                let path = self.take.paths[output].join(format!("frame_{number:06}.png"));
                let began = web_time::Instant::now();
                let decoded = picture.decoded();
                WriterCost::add(&cost.converting_ns, began);
                let began = web_time::Instant::now();
                let saved = decoded.and_then(|image| save_png(&path, &image));
                WriterCost::add(&cost.writing_ns, began);
                saved
            }
            .map_err(|message| format!("failed to write picture {number}: {message}"))?;
        }
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn write_video(
        &mut self,
        output: usize,
        picture: RawPicture,
        cost: &WriterCost,
    ) -> Result<(), String> {
        let began = web_time::Instant::now();
        let picture = picture.for_ffmpeg()?;
        WriterCost::add(&cost.converting_ns, began);
        // The first picture opens the encoders, in the order of the outputs.
        if self.videos.len() == output {
            self.videos
                .push(VideoSink::open(&self.take, output, &picture)?);
        }
        let began = web_time::Instant::now();
        let written = self.videos[output].write(&picture);
        WriterCost::add(&cost.writing_ns, began);
        written
    }

    /// Finish every output, also after one has failed; the first failure counts.
    fn finish(self, pictures: u64) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        return self
            .videos
            .into_iter()
            .map(|video| video.finish(pictures))
            .fold(Ok(()), Result::and);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = pictures;
            Ok(())
        }
    }
}

/// What the writing of a take has cost the writer, for `--record-profile`.
#[derive(Default)]
pub(crate) struct WriterCost {
    converting_ns: AtomicU64,
    writing_ns: AtomicU64,
}

impl WriterCost {
    fn add(counter: &AtomicU64, began: web_time::Instant) {
        counter.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }

    /// Milliseconds a picture spent converting, and writing.
    pub(crate) fn ms_a_picture(&self, pictures: u64) -> (f64, f64) {
        let ms = |counter: &AtomicU64| {
            counter.load(Ordering::Relaxed) as f64 / 1.0e6 / pictures.max(1) as f64
        };
        (ms(&self.converting_ns), ms(&self.writing_ns))
    }
}

/// What the writer has done, as the recorder reads it.
#[derive(Default)]
struct Written {
    pictures: AtomicU64,
    error: Mutex<Option<String>>,
    cost: WriterCost,
}

impl Written {
    fn write(
        &self,
        outputs: &mut Outputs,
        number: u64,
        pictures: Vec<RawPicture>,
    ) -> Result<(), String> {
        outputs.write(number, pictures, &self.cost)?;
        self.pictures.fetch_add(1, Ordering::Release);
        lunco_core_runtime::work_signal().raise();
        Ok(())
    }

    fn fail(&self, message: String) {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(message);
        lunco_core_runtime::work_signal().raise();
    }

    fn error(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The writer of the running take. A browser has no thread for it and writes in
/// place.
pub(crate) struct PictureWriter {
    written: Arc<Written>,
    handed_over: u64,
    #[cfg(not(target_arch = "wasm32"))]
    queue: std::sync::mpsc::Sender<(u64, Vec<RawPicture>)>,
    #[cfg(not(target_arch = "wasm32"))]
    thread: std::thread::JoinHandle<()>,
    #[cfg(target_arch = "wasm32")]
    outputs: Outputs,
}

/// How a take's writing ended.
pub(crate) struct WriterEnd {
    pub pictures: u64,
    pub result: Result<(), String>,
    pub converting_ms: f64,
    pub writing_ms: f64,
}

impl PictureWriter {
    pub(crate) fn start(take: TakeOutputs) -> Result<Self, String> {
        let written = Arc::new(Written::default());
        let mut outputs = Outputs::new(take);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (queue, pictures) = std::sync::mpsc::channel::<(u64, Vec<RawPicture>)>();
            let result = written.clone();
            let thread = std::thread::Builder::new()
                .name("picture-writer".into())
                .spawn(move || {
                    let writing = pictures.into_iter().try_for_each(|(number, picture)| {
                        result.write(&mut outputs, number, picture)
                    });
                    // Closing the outputs tells why an encoder stopped, so a
                    // failure is reported with that reason, once.
                    let closing = outputs.finish(result.pictures.load(Ordering::Acquire));
                    let failures: Vec<String> = [writing, closing]
                        .into_iter()
                        .filter_map(Result::err)
                        .collect();
                    if !failures.is_empty() {
                        result.fail(failures.join("; "));
                    }
                    lunco_core_runtime::work_signal().raise();
                })
                .map_err(|error| format!("cannot start the picture writer: {error}"))?;
            Ok(Self {
                written,
                handed_over: 0,
                queue,
                thread,
            })
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = &mut outputs;
            Ok(Self {
                written,
                handed_over: 0,
                outputs,
            })
        }
    }

    /// Give the next picture to the writer, one image for each output.
    pub(crate) fn hand_over(&mut self, picture: Vec<RawPicture>) {
        let number = self.handed_over;
        self.handed_over += 1;
        // A writer that failed has ended; its error is there to be read.
        #[cfg(not(target_arch = "wasm32"))]
        let _ = self.queue.send((number, picture));
        #[cfg(target_arch = "wasm32")]
        if let Err(message) = self.written.write(&mut self.outputs, number, picture) {
            self.written.fail(message);
        }
    }

    /// Pictures that are written completely.
    pub(crate) fn pictures_written(&self) -> u64 {
        self.written.pictures.load(Ordering::Acquire)
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.written.error()
    }

    /// Sleep until everything handed over is written or the writer has failed.
    pub(crate) fn wait_until_written(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        loop {
            let seen = lunco_core_runtime::work_signal().count();
            if self.pictures_written() >= self.handed_over
                || self.error().is_some()
                || self.thread.is_finished()
            {
                return;
            }
            lunco_core_runtime::work_signal()
                .wait_beyond(seen, std::time::Duration::from_millis(100));
        }
    }

    /// Write what was handed over, close every output and wait until the files
    /// are complete.
    pub(crate) fn finish(self) -> WriterEnd {
        #[cfg(not(target_arch = "wasm32"))]
        {
            drop(self.queue);
            if self.thread.join().is_err() {
                self.written.fail("the picture writer panicked".into());
            }
        }
        #[cfg(target_arch = "wasm32")]
        if let Err(message) = self
            .outputs
            .finish(self.written.pictures.load(Ordering::Acquire))
        {
            self.written.fail(message);
        }
        let pictures = self.written.pictures.load(Ordering::Acquire);
        let (converting_ms, writing_ms) = self.written.cost.ms_a_picture(pictures);
        WriterEnd {
            pictures,
            result: self.written.error().map_or(Ok(()), Err),
            converting_ms,
            writing_ms,
        }
    }
}

/// Whether `ffmpeg` can be started, asked before a video take is armed.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn ffmpeg_available() -> bool {
    std::process::Command::new(FFMPEG)
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
/// No child processes on wasm: video destinations are rejected there.
#[cfg(target_arch = "wasm32")]
pub(crate) fn ffmpeg_available() -> bool {
    false
}

/// The encoder program, looked up in `PATH`.
pub(crate) const FFMPEG: &str = "ffmpeg";

/// An H.264 encoder of `ffmpeg` and the arguments it takes.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq)]
struct Encoder {
    name: &'static str,
    /// Before the input.
    device: Vec<String>,
    /// After the crop, in the filter chain.
    filter: &'static str,
    quality: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Encoder {
    /// yuv420p for player compatibility; the crop keeps odd window dimensions
    /// legal for it (4:2:0 needs an even width and height).
    fn output_arguments(&self) -> Vec<String> {
        let mut arguments = vec![
            "-vf".to_owned(),
            format!("crop=trunc(iw/2)*2:trunc(ih/2)*2,{}", self.filter),
            "-c:v".to_owned(),
            self.name.to_owned(),
        ];
        arguments.extend(self.quality.iter().cloned());
        arguments
    }

    /// Everything between the input and the name of the film.
    fn film_arguments(&self, film: &Path) -> Vec<String> {
        let mut arguments = self.output_arguments();
        arguments.extend(container_arguments(film).iter().map(|&it| it.to_owned()));
        arguments
    }

    fn x264(preset: OfflineVideoPreset) -> Self {
        Self {
            name: "libx264",
            device: Vec::new(),
            filter: "format=yuv420p",
            quality: owned(&["-preset", preset.ffmpeg_name(), "-crf", "16"]),
        }
    }

    /// The encoders graphics cards have, NVIDIA's first and then those of each
    /// VAAPI device, at a constant quality close to that of x264.
    fn of_the_card(preset: OfflineVideoPreset) -> Vec<Self> {
        let mut encoders = vec![Self {
            name: "h264_nvenc",
            device: Vec::new(),
            filter: "format=yuv420p",
            quality: owned(&[
                "-preset",
                match preset {
                    OfflineVideoPreset::Ultrafast => "p1",
                    OfflineVideoPreset::Veryfast => "p4",
                    OfflineVideoPreset::Medium => "p6",
                },
                "-rc",
                "constqp",
                "-qp",
                "18",
            ]),
        }];
        let mut devices: Vec<String> = std::fs::read_dir("/dev/dri")
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.path().to_str().map(str::to_owned))
            .filter(|path| path.contains("renderD"))
            .collect();
        devices.sort();
        encoders.extend(devices.into_iter().map(|device| Self {
            name: "h264_vaapi",
            device: vec!["-vaapi_device".to_owned(), device],
            filter: "format=nv12,hwupload",
            quality: owned(&["-qp", "18"]),
        }));
        encoders
    }

    /// Encode one black picture of this size. `Err` has ffmpeg's reason.
    fn try_out(&self, program: &Path, width: u32, height: u32) -> Result<(), String> {
        let output = std::process::Command::new(program)
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(&self.device)
            .args(["-f", "lavfi", "-i"])
            .arg(format!("color=black:size={width}x{height}:rate=1"))
            .args(["-frames:v", "1"])
            .args(self.output_arguments())
            .args(["-f", "null", "-"])
            .output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(last_lines(&String::from_utf8_lossy(&output.stderr)))
        }
    }

    /// The same encoder at a constant data rate: what a live stream needs. Its
    /// viewers join at a key frame, and pictures in their own order are shown
    /// without waiting for a later one.
    fn at_a_constant_rate(mut self, kbit_s: u32, fps: u32) -> Self {
        let effort = self
            .quality
            .iter()
            .position(|argument| argument == "-preset")
            .map(|at| self.quality[at..at + 2].to_vec())
            .unwrap_or_default();
        let rate = format!("{kbit_s}k");
        self.quality = effort;
        match self.name {
            // Detailed ground spends the rate. A first look at each picture and
            // more bits for its even parts keep the light steady at key frames.
            "h264_nvenc" => self.quality.extend(owned(&[
                "-rc",
                "cbr",
                "-multipass",
                "qres",
                "-spatial-aq",
                "1",
            ])),
            "libx264" => self.quality.extend(owned(&[
                "-x264-params",
                "nal-hrd=cbr",
                "-tune",
                "zerolatency",
            ])),
            _ => self.quality.extend(owned(&["-rc_mode", "CBR"])),
        }
        self.quality.extend([
            "-b:v".to_owned(),
            rate.clone(),
            "-maxrate".to_owned(),
            rate,
            "-bufsize".to_owned(),
            format!("{}k", kbit_s * 2),
            "-g".to_owned(),
            (fps * 2).to_string(),
            "-bf".to_owned(),
            "0".to_owned(),
        ]);
        self
    }

    /// The encoder a take asked for, or x264 when no card has one that works.
    fn choose(take: &TakeOutputs, width: u32, height: u32) -> Self {
        let settings = &take.settings;
        let rated = |encoder: Self| match settings.bitrate {
            Some(kbit_s) => encoder.at_a_constant_rate(kbit_s, take.fps),
            None => encoder,
        };
        let software = rated(Self::x264(settings.preset));
        if settings.encoder == OfflineVideoEncoder::X264 {
            return software;
        }
        let mut refused = Vec::new();
        for encoder in Self::of_the_card(settings.preset).into_iter().map(rated) {
            match encoder.try_out(&take.encoder_program, width, height) {
                Ok(()) => return encoder,
                Err(reason) => refused.push(format!("{}: {reason}", encoder.name)),
            }
        }
        warn!(
            "[offline-record] no graphics card encoder works for {width}x{height}, so x264 encodes this take ({})",
            refused.join("; ")
        );
        software
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn owned(arguments: &[&str]) -> Vec<String> {
    arguments.iter().map(|&it| it.to_owned()).collect()
}

/// The end of a program's messages, on one line.
#[cfg(not(target_arch = "wasm32"))]
fn last_lines(messages: &str) -> String {
    let lines: Vec<&str> = messages
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines[lines.len().saturating_sub(4)..].join(" / ")
}

/// Whether the film is an MP4 or QuickTime file, whose index is normally
/// written last.
#[cfg(not(target_arch = "wasm32"))]
fn has_index_at_the_end(film: &Path) -> bool {
    film.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("mp4") || extension.eq_ignore_ascii_case("mov")
    })
}

/// Arguments that put every encoded picture into the file as soon as it is
/// encoded, with what a player needs to show it. The file then plays at any
/// moment, also when nothing gets the chance to complete it.
#[cfg(not(target_arch = "wasm32"))]
fn container_arguments(film: &Path) -> &'static [&'static str] {
    if has_index_at_the_end(film) {
        &[
            "-movflags",
            "+empty_moov+default_base_moof+frag_every_frame",
            "-flush_packets",
            "1",
        ]
    } else {
        &["-cluster_time_limit", "0", "-flush_packets", "1"]
    }
}

/// An `ffmpeg` in a process group of its own. Ctrl-C in a terminal goes to
/// every process of the foreground group, and `ffmpeg` answers it by dropping
/// the pictures it still has to read. It ends when its input is closed, which
/// also happens when the simulator is killed.
#[cfg(not(target_arch = "wasm32"))]
fn ffmpeg_command(program: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        std::os::windows::process::CommandExt::creation_flags(
            &mut command,
            CREATE_NEW_PROCESS_GROUP,
        );
    }
    command
}

/// Give a complete film one index in place of an entry for each picture, which
/// video editors need. The encoded pictures are copied as they are into a second
/// file that then takes the film's name, so the film is complete at any moment.
#[cfg(not(target_arch = "wasm32"))]
fn write_one_index(program: &Path, film: &Path) -> Result<(), String> {
    let extension = film
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("mp4");
    let indexed = film.with_extension(format!("indexed.{extension}"));
    let output = ffmpeg_command(program)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(film)
        .args(["-map", "0", "-c", "copy"])
        .arg(&indexed)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| error.to_string());
    let result = output.and_then(|output| {
        if output.status.success() {
            std::fs::rename(&indexed, film).map_err(|error| error.to_string())
        } else {
            Err(last_lines(&String::from_utf8_lossy(&output.stderr)))
        }
    });
    if result.is_err() {
        // Absent when ffmpeg could not create it.
        let _ = std::fs::remove_file(&indexed);
    }
    result
}

/// A spawned `ffmpeg` that encodes the raw pictures piped into it.
#[cfg(not(target_arch = "wasm32"))]
struct VideoSink {
    program: PathBuf,
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    /// Reads what ffmpeg says, so its own message explains a failure.
    messages: std::thread::JoinHandle<String>,
    path: PathBuf,
    /// Dimensions and pixels the encoder was started with. Another size would
    /// corrupt the raw stream, so a picture that differs ends the take.
    width: u32,
    height: u32,
    pixels: &'static str,
}

#[cfg(not(target_arch = "wasm32"))]
impl VideoSink {
    fn open(take: &TakeOutputs, output: usize, picture: &RawPicture) -> Result<Self, String> {
        let path = &take.paths[output];
        let (width, height) = (picture.width, picture.height);
        let encoder = Encoder::choose(take, width, height);
        let sink = Self::spawn(take, path, picture, &encoder)?;
        info!(
            "[offline-record] streaming {width}x{height} @ {} FPS into {} via ffmpeg ({}, preset {})",
            take.fps,
            path.display(),
            encoder.name,
            take.settings.preset.ffmpeg_name()
        );
        Ok(sink)
    }

    fn spawn(
        take: &TakeOutputs,
        path: &Path,
        picture: &RawPicture,
        encoder: &Encoder,
    ) -> Result<Self, String> {
        let pixels = picture
            .ffmpeg_pixels()
            .ok_or("the picture was not converted for ffmpeg")?;
        let (width, height) = (picture.width, picture.height);
        let mut child = ffmpeg_command(&take.encoder_program)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(&encoder.device)
            .args(["-f", "rawvideo", "-pix_fmt", pixels])
            .arg("-s")
            .arg(format!("{width}x{height}"))
            .arg("-r")
            .arg(take.fps.to_string())
            .args(["-i", "-"])
            .args(encoder.film_arguments(path))
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot start ffmpeg: {error}"))?;
        let stdin = child.stdin.take().expect("stdin was piped above");
        let mut stderr = child.stderr.take().expect("stderr was piped above");
        let messages = std::thread::spawn(move || {
            let mut messages = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stderr, &mut messages);
            String::from_utf8_lossy(&messages).into_owned()
        });
        Ok(Self {
            program: take.encoder_program.clone(),
            child,
            stdin,
            messages,
            path: path.to_path_buf(),
            width,
            height,
            pixels,
        })
    }

    fn write(&mut self, picture: &RawPicture) -> Result<(), String> {
        use std::io::Write;
        if (picture.width, picture.height, picture.ffmpeg_pixels())
            != (self.width, self.height, Some(self.pixels))
        {
            return Err(format!(
                "the capture changed from {}x{} {} to {}x{} {:?}",
                self.width, self.height, self.pixels, picture.width, picture.height, picture.format
            ));
        }
        let size = picture.row * picture.height as usize;
        let written = if picture.stride == picture.row {
            self.stdin.write_all(&picture.data[..size])
        } else {
            picture.rows().try_for_each(|row| self.stdin.write_all(row))
        };
        // ffmpeg closed the pipe: its own message says why.
        written.map_err(|error| match self.child.wait() {
            Ok(status) => format!("ffmpeg stopped taking pictures ({error}; {status})"),
            Err(_) => format!("ffmpeg stopped taking pictures ({error})"),
        })
    }

    /// Close the encoder's input and wait until it has written the end of the
    /// file.
    fn finish(self, pictures: u64) -> Result<(), String> {
        let Self {
            program,
            mut child,
            stdin,
            messages,
            path,
            ..
        } = self;
        drop(stdin);
        let status = child.wait();
        let said = last_lines(&messages.join().unwrap_or_default());
        match status {
            Ok(status) if status.success() => {
                if !said.is_empty() {
                    warn!("[offline-record] ffmpeg: {said}");
                }
                if has_index_at_the_end(&path)
                    && let Err(reason) = write_one_index(&program, &path)
                {
                    warn!(
                        "[offline-record] {} is complete and plays, but some video editors may not open it, because its index could not be written: {reason}",
                        path.display()
                    );
                }
                info!(
                    "[offline-record] video finalized: {pictures} frames encoded into {}",
                    path.display()
                );
                Ok(())
            }
            Ok(status) => Err(format!(
                "ffmpeg ended with {status}, {} may be incomplete: {}",
                path.display(),
                if said.is_empty() {
                    "it gave no reason"
                } else {
                    &said
                }
            )),
            Err(error) => Err(format!(
                "waiting for ffmpeg failed: {error}; {} may be incomplete",
                path.display()
            )),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const SIZE: u32 = 64;

    /// A directory of this test's own, with a stand-in for ffmpeg: a shell
    /// script whose last argument is the output, as ffmpeg's is.
    fn take(name: &str, script: &str, encoder: OfflineVideoEncoder) -> TakeOutputs {
        use std::os::unix::fs::PermissionsExt;
        let directory =
            std::env::temp_dir().join(format!("lunco-writer-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let program = directory.join("encoder");
        std::fs::write(
            &program,
            format!("#!/bin/sh\nfor out in \"$@\"; do :; done\n{script}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        TakeOutputs {
            paths: vec![directory.join("film.mp4")],
            video: true,
            fps: 30,
            settings: OfflineVideoSettings {
                encoder,
                ..Default::default()
            },
            encoder_program: program,
        }
    }

    fn picture(shade: u8, stride: usize) -> RawPicture {
        let row = SIZE as usize * 4;
        let mut data = vec![0; stride * SIZE as usize];
        for line in data.chunks_mut(stride) {
            line[..row].fill(shade);
        }
        RawPicture {
            data,
            width: SIZE,
            height: SIZE,
            format: TextureFormat::Bgra8UnormSrgb,
            row,
            stride,
        }
    }

    #[test]
    fn a_slow_encoder_gets_every_picture_complete_and_in_order() {
        const PICTURES: u8 = 40;
        // Reads nothing for a while, so the pipe is full and pictures queue up.
        let take = take(
            "slow",
            "case \"$*\" in *'-c copy'*) exit 1;; esac\nsleep 0.4; exec cat > \"$out\"",
            OfflineVideoEncoder::X264,
        );
        let film = take.paths[0].clone();
        let mut writer = PictureWriter::start(take).unwrap();
        let row = SIZE as usize * 4;
        for shade in 0..PICTURES {
            // Every other picture has padded rows, which are not part of it.
            let stride = row + if shade % 2 == 0 { 0 } else { 32 };
            writer.hand_over(vec![picture(shade, stride)]);
        }
        assert!(writer.pictures_written() < u64::from(PICTURES));
        let end = writer.finish();
        assert_eq!(end.result, Ok(()));
        assert_eq!(end.pictures, u64::from(PICTURES));
        let expected: Vec<u8> = (0..PICTURES)
            .flat_map(|shade| vec![shade; row * SIZE as usize])
            .collect();
        assert!(std::fs::read(&film).unwrap() == expected);
        std::fs::remove_dir_all(film.parent().unwrap()).unwrap();
    }

    #[test]
    fn every_encoder_writes_a_film_that_plays_when_it_is_cut_off() {
        let mut encoders = Encoder::of_the_card(OfflineVideoPreset::Medium);
        encoders.push(Encoder::x264(OfflineVideoPreset::Ultrafast));
        for encoder in encoders {
            for (film, expected) in [
                (
                    "a.mp4",
                    "-movflags +empty_moov+default_base_moof+frag_every_frame -flush_packets 1",
                ),
                (
                    "a.MOV",
                    "-movflags +empty_moov+default_base_moof+frag_every_frame -flush_packets 1",
                ),
                ("a.mkv", "-cluster_time_limit 0 -flush_packets 1"),
            ] {
                let arguments = encoder.film_arguments(Path::new(film)).join(" ");
                assert!(
                    arguments.contains(encoder.name) && arguments.ends_with(expected),
                    "{film}: {arguments}"
                );
            }
        }
    }

    #[test]
    fn a_finished_film_gets_one_index_and_leaves_no_second_file() {
        let take = take(
            "indexed",
            "case \"$*\" in *'-c copy'*) printf indexed > \"$out\";; *) exec cat > \"$out\";; esac",
            OfflineVideoEncoder::X264,
        );
        let film = take.paths[0].clone();
        let mut writer = PictureWriter::start(take).unwrap();
        writer.hand_over(vec![picture(7, SIZE as usize * 4)]);
        assert_eq!(writer.finish().result, Ok(()));
        assert_eq!(std::fs::read(&film).unwrap(), b"indexed");
        assert!(!film.with_extension("indexed.mp4").exists());
        std::fs::remove_dir_all(film.parent().unwrap()).unwrap();
    }

    /// Ctrl-C reaches the processes of the simulator's group.
    #[test]
    fn the_encoder_has_a_process_group_of_its_own() {
        let output = ffmpeg_command(Path::new("sh"))
            .args(["-c", "echo $$; ps -o pgid= -p $$"])
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let ids: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(ids.len(), 2, "{text}");
        assert_eq!(ids[0], ids[1]);
    }

    #[test]
    fn an_encoder_that_stops_explains_itself() {
        let take = take(
            "dead",
            "echo 'film.mp4: No space left on device' >&2; exit 28",
            OfflineVideoEncoder::X264,
        );
        let directory = take.paths[0].parent().unwrap().to_path_buf();
        let mut writer = PictureWriter::start(take).unwrap();
        for shade in 0..200 {
            writer.hand_over(vec![picture(shade, SIZE as usize * 4)]);
        }
        writer.wait_until_written();
        let error = writer.error().expect("the writer has failed");
        assert!(error.contains("No space left on device"), "{error}");
        assert!(writer.finish().result.is_err());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn without_a_card_encoder_the_take_uses_x264() {
        // Refuses every encoder but x264, as a machine without one does.
        let refusing = take(
            "refusing",
            "case \"$*\" in *libx264*) cat > \"$out\";; *) echo 'Cannot load the encoder' >&2; exit 1;; esac",
            OfflineVideoEncoder::Card,
        );
        assert_eq!(Encoder::choose(&refusing, SIZE, SIZE).name, "libx264");
        let accepting = take("accepting", "exit 0", OfflineVideoEncoder::Card);
        assert_eq!(Encoder::choose(&accepting, SIZE, SIZE).name, "h264_nvenc");
        for take in [refusing, accepting] {
            std::fs::remove_dir_all(take.paths[0].parent().unwrap()).unwrap();
        }
    }
}
