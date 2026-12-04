within LunCo.Process;
model Buffer "Bounded store between units: a hopper, silo, tank or rack, moved once a step"
  parameter Real step_time(unit="s", min=1e-3) = 60 "Step of the units it serves";
  parameter Real capacity_kg(unit="kg", min=0) = 1000 "Most it holds";
  parameter Real start_kg(unit="kg", min=0) = 0 "Held at the start";
  input Real in_kg(unit="kg") "Given to the store in this step, limited by its producer to room_kg";
  input Real out_kg(unit="kg") "Taken from the store in this step, limited by its consumer to available_kg";
  output Real available_kg(unit="kg") = pre(level_kg) "Held at the start of this step";
  output Real room_kg(unit="kg") = capacity_kg - pre(level_kg) "Free at the start of this step";
  output Real fill = pre(level_kg)/max(capacity_kg, 1e-9) "Share of capacity in use";
  discrete Real level_kg(unit="kg", start=start_kg, fixed=true) "Held now";
  discrete Real received_kg(unit="kg", start=0, fixed=true) "Given since the start";
  discrete Real released_kg(unit="kg", start=0, fixed=true) "Taken since the start";
  discrete Real spilled_kg(unit="kg", start=0, fixed=true) "Given beyond capacity; nonzero means producers share room without a rule";
  discrete Real short_kg(unit="kg", start=0, fixed=true) "Taken beyond what was held; nonzero means consumers share stock without a rule";
algorithm
  when sample(step_time, step_time) then
    level_kg := min(capacity_kg, max(0, pre(level_kg) + in_kg - out_kg));
    spilled_kg := pre(spilled_kg) + max(0, pre(level_kg) + in_kg - out_kg - capacity_kg);
    short_kg := pre(short_kg) + max(0, out_kg - in_kg - pre(level_kg));
    received_kg := pre(received_kg) + in_kg;
    released_kg := pre(released_kg) + out_kg;
  end when;
  annotation(Documentation(info="<html>
<p>Producers and consumers read <code>room_kg</code> and <code>available_kg</code> from the
previous step and move their amount in this step, so a chain of units never forms an
algebraic loop. The store clamps to 0 and <code>capacity_kg</code> and books any excess in
<code>spilled_kg</code> or <code>short_kg</code>. A correct plant keeps both at zero.</p>
<p>Balance: <code>start_kg + received_kg = level_kg + released_kg + spilled_kg - short_kg</code>.</p>
</html>"));
end Buffer;
