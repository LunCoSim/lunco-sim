within LunCo.Process;
model BatchMachine "Batch unit: fill, process, discharge, clean. A mixer, reactor, oven or press"
  type State = enumeration(idle, filling, processing, discharging, cleaning);
  extends LunCo.Process.StateMachine;
  parameter Real batch_kg(unit="kg", min=0) = 50 "Charge of one batch";
  parameter Real start_kg(unit="kg", min=0) = batch_kg "Feed that must wait upstream before a batch starts";
  parameter Real fill_rate(unit="kg/s", min=0) = 0.1 "Fastest charging";
  parameter Real discharge_rate(unit="kg/s", min=0) = 0.1 "Fastest emptying of product";
  parameter Real process_seconds(unit="s", min=0) = 3600 "Processing hold";
  parameter Real clean_seconds(unit="s", min=0) = 0 "Turnaround after emptying";
  parameter Real yield(min=0, max=1) = 1 "Product share of the charge; the rest leaves as residue when processing ends";
  parameter Real idle_load(min=0, max=1) = 0.1 "Load share while filling, discharging or cleaning";
  input Real supply_kg(unit="kg") "Feed available upstream at the start of this step";
  input Real room_kg(unit="kg") "Room downstream at the start of this step";
  output Real take_kg(unit="kg") "Feed taken in this step";
  output Real give_kg(unit="kg") "Product given in this step";
  output Real filling = if pre(state) == Integer(State.filling) and able then 1 else 0 "1 while it takes feed";
  output Real processing = if pre(state) == Integer(State.processing) then 1 else 0 "1 while it processes";
  output Real discharging = if pre(state) == Integer(State.discharging) and able then 1 else 0 "1 while it empties";
  output Real load "Electric load share, 0 to 1";
  discrete Real held_kg(unit="kg", start=0, fixed=true) "Inside the machine";
  discrete Real batches(start=0, fixed=true) "Batches finished";
  discrete Real fed_kg(unit="kg", start=0, fixed=true) "Feed taken since the start";
  discrete Real product_kg(unit="kg", start=0, fixed=true) "Product given since the start";
  discrete Real residue_kg(unit="kg", start=0, fixed=true) "Residue since the start";
  discrete Real down_time(unit="s", start=0, fixed=true) "Time it could not work";
protected
  constant Integer leaves[5] = {Integer(State.idle), Integer(State.filling), Integer(State.processing), Integer(State.discharging), Integer(State.cleaning)};
  constant Integer enters[5] = {Integer(State.filling), Integer(State.processing), Integer(State.discharging), Integer(State.cleaning), Integer(State.idle)};
equation
  take_kg = filling*max(0, min(min(fill_rate*step_time, batch_kg - pre(held_kg)), supply_kg));
  give_kg = discharging*max(0, min(min(discharge_rate*step_time, pre(held_kg)), room_kg));
  load = if not able then 0 elseif pre(state) == Integer(State.processing) then 1 elseif pre(state) == Integer(State.idle) then 0 else idle_load;
algorithm
  when sample(step_time, step_time) then
    (state, timer, rule) := LunCo.Process.nextState(pre(state), pre(timer) + advance, leaves, enters, {
      able and supply_kg >= start_kg - 1e-6,                  // 1 enough feed waits
      able and pre(held_kg) + take_kg >= batch_kg - 1e-6,     // 2 full
      pre(timer) + advance >= process_seconds - 1e-6,         // 3 processed
      able and pre(held_kg) - give_kg <= 1e-6,                // 4 empty
      pre(timer) + advance >= clean_seconds - 1e-6});         // 5 clean
    // Processing ends: the residue leaves, the product stays to be discharged.
    held_kg := (pre(held_kg) + take_kg - give_kg)*(if rule == 3 then yield else 1);
    residue_kg := pre(residue_kg) + (if rule == 3 then (pre(held_kg) + take_kg - give_kg)*(1 - yield) else 0);
    fed_kg := pre(fed_kg) + take_kg;
    product_kg := pre(product_kg) + give_kg;
    batches := pre(batches) + (if rule == 4 then 1 else 0);
    down_time := pre(down_time) + (if able then 0 else step_time);
  end when;
  annotation(Documentation(info="<html>
<p>Feed is taken from <code>supply_kg</code> and product given to <code>room_kg</code>, both
read at the start of the step. Connect each to one <code>Buffer</code>; two machines
drawing on one buffer must share it by a rule of the composing model, or the
buffer's <code>spilled_kg</code> and <code>short_kg</code> ledgers show the clash.</p>
<p>While <code>up</code> is 0 the machine holds its batch and its timer stands: no work
is done, and <code>down_time</code> counts the loss.
Mass balance: <code>fed_kg = product_kg + residue_kg + held_kg</code>.</p>
</html>"));
end BatchMachine;
