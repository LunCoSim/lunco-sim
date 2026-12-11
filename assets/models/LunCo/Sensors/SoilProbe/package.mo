within LunCo.Sensors;
package SoilProbe "An analog soil-moisture probe read by an Arduino, layer by layer"
  annotation(Documentation(info="<html>
<p>Each layer is a class that can be tested on its own, and
<code>ProbeFeed</code> composes them behind the typed boundary that a live
serial bridge writes.</p>
<ol>
<li><code>SoilWaterStore</code>: soil wetness, watering, infiltration and drainage.</li>
<li><code>MoistureSensor</code>: what the sensing element reports, with its dry/wet
response curve and calibration drift.</li>
<li><code>AnalogProbeOutput</code>: the voltage on the Arduino A0 pin.</li>
<li><code>AnalogReadSketch</code>: the sketch's <code>analogRead(A0)</code> every
period and the <code>Serial.println</code> frame it emits.</li>
<li><code>SerialFeed</code>: the host bridge, which calibrates frames to wetness and
reports missed and stale readings.</li>
<li><code>ProbeFeed</code>: one <code>simulated</code> input selects the live bridge
inputs or the simulated chain; its outputs are the same either way.</li>
</ol>
</html>"));
end SoilProbe;
