within LunCo.Sensors.SoilProbe;
model SerialFeed "Host bridge: frames from the serial line to calibrated, sequenced samples"
  parameter Real period(unit="s", min=1e-3) = 0.5 "Step at which the bridge reads the line";
  parameter Real phase(unit="s", min=0) = 0.25
    "Offset of the bridge's reads from the sketch's frames, so a read sees a settled line";
  parameter Real dry_raw = 800 "Calibration count in dry soil";
  parameter Real wet_raw = 300 "Calibration count in saturated soil";
  parameter Real adc_max = 1023 "Largest valid count";
  parameter Real stale_after(unit="s") = 1.5 "Silence after which the feed is reported stale";
  input Real frame_counts "Payload of the last frame";
  input Real frames_sent "Frames the board has printed";
  input Real epoch_unix_s(unit="s") = 0 "UTC of simulation time zero, Unix seconds";
  input Real fault_missed = 0 "1 while frames arrive corrupted";
  input Real fault_stale = 0 "1 while no frames arrive";
  output Real moisture = wet "Calibrated relative wetness, 0 to 1";
  output Real sample_seq = seq "Sequence of the last published sample";
  output Real sample_valid = valid "1 for a current valid sample";
  output Real sample_time_s(unit="s") = stamp "UTC of the last valid sample, Unix seconds";
  output Real stale = silent "1 after the line went silent for stale_after";
  discrete Real wet(start=0, fixed=true);
  discrete Real seq(start=0, fixed=true);
  discrete Real valid(start=0, fixed=true);
  discrete Real stamp(start=0, fixed=true);
  discrete Real silent(start=0, fixed=true);
  discrete Real received(start=0, fixed=true) "Frames taken off the line";
  discrete Real quiet(unit="s", start=0, fixed=true) "Time since the last frame";
protected
  Real arrived "1 when a new frame is on the line this step";
  Real readable "1 when that frame holds a count in range";
equation
  arrived = if fault_stale < 0.5 and frames_sent > pre(received) + 0.5 then 1 else 0;
  readable = if fault_missed < 0.5 and frame_counts >= 0 and frame_counts <= adc_max then 1 else 0;
algorithm
  when sample(phase, period) then
    received := if fault_stale < 0.5 then frames_sent else pre(received);
    quiet := if arrived > 0.5 then 0 else pre(quiet) + period;
    silent := if arrived > 0.5 then 0 elseif quiet >= stale_after - 1e-6 then 1 else pre(silent);
    seq := pre(seq) + (if arrived > 0.5 or silent > pre(silent) then 1 else 0);
    valid := if arrived > 0.5 then readable elseif silent > 0.5 then 0 else pre(valid);
    wet := if arrived > 0.5 and readable > 0.5
      then max(0, min(1, (frame_counts - dry_raw)/(wet_raw - dry_raw))) else pre(wet);
    stamp := if arrived > 0.5 and readable > 0.5 then epoch_unix_s + time else pre(stamp);
  end when;
  annotation(Documentation(info="<html><p>Mirrors the Soil King bridge: a readable
frame publishes a calibrated sample and advances the sequence; a corrupted frame
advances the sequence with the sample invalid; a line silent for
<code>stale_after</code> advances it once more, invalid, until frames resume.</p></html>"));
end SerialFeed;
