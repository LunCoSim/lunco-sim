within LunCo.Sensors.SoilProbe;
model AnalogReadSketch "The soil_probe sketch: analogRead(A0) and Serial.println every period"
  parameter Real period(unit="s", min=1e-3) = 0.5 "delay() between readings";
  parameter Real reference_volts(unit="V") = 5 "ADC reference voltage";
  parameter Real adc_max = 1023 "Largest ADC count (10-bit)";
  input Real a0_volts(unit="V") "Voltage at A0";
  input Real powered = 1 "1 while the board runs the sketch";
  output Real frame_counts = counts "Payload of the last frame: the decimal ADC count it printed";
  output Real frames_sent = frames "Frames printed so far, one line each";
  discrete Real counts(start=0, fixed=true);
  discrete Real frames(start=0, fixed=true);
algorithm
  when sample(period, period) then
    counts := if powered > 0.5
      then min(adc_max, LunCo.Process.whole(max(0, a0_volts)/reference_volts*(adc_max + 1)))
      else pre(counts);
    frames := pre(frames) + (if powered > 0.5 then 1 else 0);
  end when;
  annotation(Documentation(info="<html><p>Each frame on the wire is the count in
decimal followed by CR LF, as <code>Serial.println(analogRead(A0))</code> prints
it at 115200 baud. The model carries the frame payload and the frame count.</p></html>"));
end AnalogReadSketch;
