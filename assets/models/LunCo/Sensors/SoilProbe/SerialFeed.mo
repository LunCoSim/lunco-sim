within LunCo.Sensors.SoilProbe;
model SerialFeed "Host bridge: frames from the serial line to calibrated, sequenced samples"
  parameter Real period(unit="s", min=1e-3) = 0.1
    "Step at which the bridge polls the line, well inside the board's frame period so no frame is merged";
  parameter Real phase(unit="s", min=0) = 0.05
    "Offset of the bridge's reads from the sketch's frames, so a read sees a settled line";
  parameter Real dry_raw = 800 "Calibration count in dry soil";
  parameter Real wet_raw = 300 "Calibration count in saturated soil";
  parameter Real adc_max = 1023 "Largest valid count";
  parameter Real stale_after(unit="s") = 1.5 "Silence after which the feed is reported stale";
  input Real frame_counts "Payload of the last frame";
  input Real line_frames "Frames taken off the line so far, readable or not";
  input Real frame_readable "1 when the last frame parsed as a decimal count";
  input Real frame_time_s(unit="s") "UTC at which the last frame was received, Unix seconds";
  input Real line_source "Identity of the line the frames come from; a change starts a new line";
  output Real moisture = wet "Calibrated relative wetness, 0 to 1";
  output Real sample_seq = seq "Sequence of the last published sample";
  output Real sample_valid = valid "1 for a current valid sample";
  output Real sample_time_s(unit="s") = stamp "UTC of the last valid sample, Unix seconds";
  output Real stale = silent "1 after the line went silent for stale_after";
  output Real frames_seen = received "Line frame count at the last read";
  discrete Real wet(start=0, fixed=true);
  discrete Real seq(start=0, fixed=true);
  discrete Real valid(start=0, fixed=true);
  discrete Real stamp(start=0, fixed=true);
  discrete Real silent(start=0, fixed=true);
  discrete Real received(start=0, fixed=true) "Frames taken off the line";
  discrete Real quiet(unit="s", start=0, fixed=true) "Time since the last frame";
  discrete Real line(start=0, fixed=true) "Line the frame count and times belong to";
  discrete Real latest(unit="s", start=0, fixed=true) "Receipt time of the last valid sample on this line";
protected
  Real switched "1 when the frames now come from another line";
  Real arrived "1 when a new frame is on the line this step";
  Real readable "1 when that frame holds an in-range count received after the line's last sample";
equation
  switched = if abs(line_source - pre(line)) > 0.5 then 1 else 0;
  arrived = if switched < 0.5 and line_frames > pre(received) + 0.5 then 1 else 0;
  readable = if frame_readable > 0.5 and frame_counts >= 0 and frame_counts <= adc_max
    and frame_time_s > pre(latest) then 1 else 0;
algorithm
  when sample(phase, period) then
    line := line_source;
    received := if switched > 0.5 then line_frames else max(pre(received), line_frames);
    quiet := if arrived > 0.5 then 0 else pre(quiet) + period;
    silent := if arrived > 0.5 then 0 elseif quiet >= stale_after - 1e-6 then 1 else pre(silent);
    seq := pre(seq) + (if arrived > 0.5 or silent > pre(silent) then 1 else 0);
    valid := if arrived > 0.5 then readable elseif silent > 0.5 then 0 else pre(valid);
    wet := if arrived > 0.5 and readable > 0.5
      then max(0, min(1, (frame_counts - dry_raw)/(wet_raw - dry_raw))) else pre(wet);
    stamp := if arrived > 0.5 and readable > 0.5 then frame_time_s else pre(stamp);
    latest := if switched > 0.5 then 0 elseif arrived > 0.5 and readable > 0.5 then frame_time_s
      else pre(latest);
  end when;
  annotation(Documentation(info="<html><p>The one owner of calibration and feed
health for live and simulated probes. A readable frame publishes a calibrated
sample and advances the sequence; an unreadable, out-of-range or out-of-order
frame advances the sequence with the sample invalid; a line silent for
<code>stale_after</code> of simulation time advances it once more, invalid,
until frames resume. A change of <code>line_source</code> starts a new line: the
frame already on it is not published, and frame order and silence restart from
its next frame. Silence is measured on the simulation clock, so a paused
simulation never reports a stale feed.</p></html>"));
end SerialFeed;
