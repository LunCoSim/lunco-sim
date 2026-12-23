within LunCo.Sensors;
package SoilProbe "An analog soil-moisture probe read by an Arduino, layer by layer"
  annotation(Documentation(info="<html>
<p>Each layer is a class that can be tested on its own, and
<code>ProbeFeed</code> composes them behind the typed boundary that a live
serial bridge writes raw frames into.</p>
<ol>
<li><code>LunCo.Soil.LayeredColumn</code> with <code>LunCo.Soil.WateringDose</code>: the soil
water at the probe, watering, drainage.</li>
<li><code>LunCo.Soil.MoistureSensor</code>: what the sensing element reports, with its dry/wet
response curve and calibration drift.</li>
<li><code>AnalogProbeOutput</code>: the voltage on the Arduino A0 pin.</li>
<li><code>AnalogReadSketch</code>: the sketch's <code>analogRead(A0)</code> every
period and the <code>Serial.println</code> frame it emits.</li>
<li><code>SerialFeed</code>: the host bridge's rules, which calibrate frames to
wetness, sequence them and report unreadable, out-of-order and stale readings.
It is the one owner of those rules for live and simulated frames.</li>
<li><code>ProbeFeed</code>: one <code>simulated</code> input selects whether
<code>SerialFeed</code> reads the live bridge's raw frames or the simulated
sketch's; calibration is authored on the prim and the outputs are the same either
way.</li>
</ol>
</html>"));
end SoilProbe;
