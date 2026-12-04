within LunCo;
package Process "Plant and operations: machines, vehicles and people that work in steps"
  annotation(Documentation(info="<html>
<p>Building blocks for whole-plant models such as a regolith processing line, a
factory floor or a base logistics loop. Everything here moves material, energy
and decisions once per <code>step_time</code> from the previous step's values, so a
plant of hundreds of units stays free of algebraic loops and gives the same
result in LunCoSim (Rumoca) and in OpenModelica.</p>
<ul>
<li><code>StateMachine</code> and <code>nextState</code>: the shared engine. A unit names
its states in its own enumeration and lists its rules in two tables.</li>
<li><code>BatchMachine</code>: fill, process, discharge, clean. A mixer, reactor, oven or
sintering press.</li>
<li><code>Buffer</code>: a bounded store between units, with a spill ledger.</li>
<li><code>StepLoad</code>: electric power, energy, running hours and starts of one unit.</li>
<li><code>SampledSensor</code>: a reading at its own period and resolution.</li>
<li><code>pick</code>, <code>firstMin</code>, <code>whole</code>: lookups that stay cheap and exact in Rumoca.</li>
</ul>
<p>See <code>Examples.RegolithOxygenPlant</code> and the LunCoSim skill
<code>skills/author-modelica-system/SKILL.md</code>.</p>
</html>"));
end Process;
