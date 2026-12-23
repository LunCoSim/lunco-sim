within LunCo;
package Soil "Water in the ground: storage, daily balance, drip watering and what a probe reads"
  annotation(Documentation(info="<html>
<p>One description of soil water that a balance, a field picture and a probe can share.
Water amounts are depths in <code>mm</code> (1 mm on 1 m2 is 1 litre); inputs are rates in
<code>mm/d</code>.</p>
<ul>
<li><code>SoilLayer</code>: one layer with field capacity, wilting point and saturation.</li>
<li><code>WaterBucket</code>: the whole depth as one layer (the FAO-56 bucket).</li>
<li><code>LayeredColumn</code>: several layers, each draining into the next.</li>
<li><code>PartialSoil</code>: the inputs and outputs both of them share, so a scene can swap one
for the other without changing a connection.</li>
<li><code>DripEmitter</code>: a dripper's volume, wetted radius and depth, and the watering rate
it gives the soil.</li>
<li><code>WateringDose</code>: a marked watering event as a watering rate.</li>
<li><code>MoistureSensor</code>: what a probe's sensing element reports for a water content.</li>
</ul>
<p>Every class updates once per <code>step_time</code>. A day suits a water balance; a probe
simulation uses half a second. The layers drain what is above field capacity over
<code>drainage_time</code>, so a daily step drains it all and a short step shows it leaving.</p>
<p>These are storage models. They do not predict where a wetting front is or when it
arrives; that needs measured hydraulic conductivity.</p>
</html>"));
end Soil;
