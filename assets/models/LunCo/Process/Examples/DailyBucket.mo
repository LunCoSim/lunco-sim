within LunCo.Process.Examples;
model DailyBucket "Water held in a store that is filled and emptied once a day"
  parameter Real step_time(unit="s", min=1e-3) = 86400 "Time between balance updates";
  parameter Real capacity(unit="mm", min=0) = 120 "Most water the store holds; the rest drains";
  parameter Real storage_start(unit="mm", min=0) = 60 "Water held at the start";
  input Real rain(unit="mm/d") = 0 "Water arriving from above";
  input Real irrigation(unit="mm/d") = 0 "Water added on purpose";
  input Real demand(unit="mm/d") = 4 "Water the plants take while the store holds enough";
  discrete Real storage(unit="mm", start=storage_start, fixed=true) "Water held after the last step";
  discrete Real taken(unit="mm", start=0, fixed=true) "Water used in the last step";
  discrete Real drained(unit="mm", start=0, fixed=true) "Water lost past the capacity in the last step";
  output Real fill = storage/max(capacity, 1e-9) "Fraction of the capacity in use";
protected
  Real gain(unit="mm") = (rain + irrigation)*step_time/86400 "Water arriving in one step";
  Real want(unit="mm") = demand*step_time/86400 "Water wanted in one step";
algorithm
  when sample(step_time, step_time) then
    taken := min(want, pre(storage) + gain);
    drained := max(0, pre(storage) + gain - taken - capacity);
    storage := pre(storage) + gain - taken - drained;
  end when;
  annotation(Documentation(info="<html><p>A step-by-step balance is a model of the
simulated system even when it has no derivative: it carries <code>storage</code> from one
step to the next and every quantity has a unit. It belongs in Modelica, where batch runs,
sweeps and OpenModelica give the same trajectory. Rhai writes <code>rain</code>,
<code>irrigation</code> and <code>demand</code>, sequences the days and formats
<code>storage</code> for display; it does not recompute the balance.</p></html>"));
end DailyBucket;
