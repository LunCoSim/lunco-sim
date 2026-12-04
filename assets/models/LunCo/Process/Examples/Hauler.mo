within LunCo.Process.Examples;
model Hauler "Regolith hauler: dig a load at the pit, drive to the plant, dump into the hopper, return"
  type State = enumeration(loading, toPlant, dumping, returning);
  extends LunCo.Process.StateMachine;
  parameter Real payload_kg(unit="kg", min=0) = 500 "One load";
  parameter Real load_seconds(unit="s", min=0) = 900 "Digging one load";
  parameter Real trip_m(unit="m", min=0) = 600 "Pit to plant";
  parameter Real speed(unit="m/s", min=1e-3) = 0.5 "Driving speed";
  parameter Real dump_rate(unit="kg/s", min=0) = 5 "Emptying into the hopper";
  parameter Real empty_kg(unit="kg", min=0) = 800 "Vehicle without load";
  parameter Real gravity(unit="m/s2") = 1.62 "Surface gravity, the Moon by default";
  parameter Real rolling = 0.15 "Rolling resistance on loose regolith, assumed";
  parameter Real efficiency(min=0.01, max=1) = 0.6 "Battery to wheel";
  parameter Real dig_kw(unit="kW", min=0) = 2 "Excavating";
  parameter Real standby_kw(unit="kW", min=0) = 0.1;
  input Real room_kg(unit="kg") "Room in the hopper at the start of this step";
  output Real give_kg(unit="kg") "Dumped in this step";
  output Real driving = if able and (pre(state) == Integer(State.toPlant) or pre(state) == Integer(State.returning)) then 1 else 0 "1 while it drives";
  output Real power_kw(unit="kW") "Electric power";
  discrete Real onboard_kg(unit="kg", start=0, fixed=true) "Load on board";
  discrete Real mined_kg(unit="kg", start=0, fixed=true) "Dug since the start";
  discrete Real trips(start=0, fixed=true) "Loads delivered";
  discrete Real down_time(unit="s", start=0, fixed=true) "Time it could not work";
protected
  constant Integer leaves[4] = {Integer(State.loading), Integer(State.toPlant), Integer(State.dumping), Integer(State.returning)};
  constant Integer enters[4] = {Integer(State.toPlant), Integer(State.dumping), Integer(State.returning), Integer(State.loading)};
  parameter Real travel_seconds(unit="s") = trip_m/speed;
equation
  give_kg = if able and pre(state) == Integer(State.dumping) then max(0, min(min(dump_rate*step_time, pre(onboard_kg)), room_kg)) else 0;
  power_kw = if not able then 0
    elseif pre(state) == Integer(State.loading) then dig_kw
    elseif driving > 0.5 then standby_kw + (empty_kg + pre(onboard_kg))*gravity*rolling*speed/(efficiency*1000)
    else standby_kw;
algorithm
  when sample(step_time, step_time) then
    (state, timer, rule) := LunCo.Process.nextState(pre(state), pre(timer) + advance, leaves, enters, {
      pre(timer) + advance >= load_seconds - 1e-6,   // 1 loaded
      pre(timer) + advance >= travel_seconds - 1e-6, // 2 at the plant
      pre(onboard_kg) - give_kg <= 1e-6,             // 3 empty
      pre(timer) + advance >= travel_seconds - 1e-6}); // 4 back at the pit
    onboard_kg := pre(onboard_kg) - give_kg + (if rule == 1 then payload_kg else 0);
    mined_kg := pre(mined_kg) + (if rule == 1 then payload_kg else 0);
    trips := pre(trips) + (if rule == 3 then 1 else 0);
    down_time := pre(down_time) + (if able then 0 else step_time);
  end when;
  annotation(Documentation(info="<html><p>A hauler waits at the hopper with its load
while the hopper is full. Driving power follows rolling resistance in the authored
<code>gravity</code>; the vehicle is assumed to charge from the plant bus.</p></html>"));
end Hauler;
