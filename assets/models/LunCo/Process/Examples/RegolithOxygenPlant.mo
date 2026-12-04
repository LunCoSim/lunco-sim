within LunCo.Process.Examples;
model RegolithOxygenPlant "Lunar oxygen pilot plant: a hauler feeds a batch reduction reactor on solar power and a battery"
  // Every rating, time and yield here is an illustrative assumption, not a design value.
  parameter Real step_time(unit="s", min=1e-3) = 60 "Decision step of every unit";
  parameter Real synodic_seconds(unit="s") = 2551443 "Sunrise to sunrise at an equatorial site";
  parameter Real array_peak_kw(unit="kW", min=0) = 60 "Solar array at noon";
  parameter Real battery_kwh(unit="kW.h", min=0) = 800 "Usable storage";
  parameter Real reserve_kwh(unit="kW.h", min=0) = 600 "Kept for the night: survival and standby loads for about 354 h; production stops below it";
  parameter Real resume_kwh(unit="kW.h", min=0) = 650 "Production resumes above it";
  parameter Real survival_kw(unit="kW", min=0) = 1 "Heaters and avionics, always on";
  parameter Real crew = 4 "People breathing from the store";
  parameter Real o2_per_crew_day(unit="kg") = 0.84 "Metabolic oxygen per person and day";
  parameter Real hopper_kg(unit="kg", min=0) = 2000 "Regolith hopper at the reactor";
  parameter Real charge_kg(unit="kg", min=0) = 100 "Regolith in one reactor batch";
  parameter Real reduction_seconds(unit="s", min=0) = 14400 "Hold at temperature";
  parameter Real turnaround_seconds(unit="s", min=0) = 1800 "Spent regolith out, reactor sealed again";
  parameter Real o2_yield(min=0, max=1) = 0.03 "Oxygen per kg of regolith";
  parameter Real reactor_kw(unit="kW", min=0) = 25 "Reactor at temperature";
  parameter Real reactor_standby_kw(unit="kW", min=0) = 0.5 "Reactor idle";
  parameter Real o2_tank_kg(unit="kg", min=0) = 1000 "Oxygen store";
  parameter Real o2_start_kg(unit="kg", min=0) = 100 "Oxygen in store at the start";
  input Real reactor_up = 1 "1 while the reactor is in working order";
  input Real hauler_up = 1 "1 while the hauler is in working order";
  discrete Real powered(start=1, fixed=true) "1 while the battery allows production";
  // Units read pre(powered): powered follows the battery, the battery the demand and the
  // demand the units, so a same-step read would be a discrete loop that Rumoca rejects.
  Hauler hauler(step_time=step_time, up=hauler_up*pre(powered), room_kg=hopper.room_kg);
  LunCo.Process.Buffer hopper(step_time=step_time, capacity_kg=hopper_kg, in_kg=hauler.give_kg, out_kg=reactor.take_kg);
  LunCo.Process.BatchMachine reactor(step_time=step_time, batch_kg=charge_kg, fill_rate=hauler.dump_rate/10, discharge_rate=charge_kg*o2_yield/turnaround_seconds,
    process_seconds=reduction_seconds, clean_seconds=turnaround_seconds, yield=o2_yield, idle_load=reactor_standby_kw/reactor_kw,
    up=reactor_up*pre(powered), supply_kg=hopper.available_kg, room_kg=oxygen.room_kg) "Reduction reactor; product is oxygen, residue is spent regolith";
  LunCo.Process.StepLoad reactor_power(step_time=step_time, rated_kw=reactor_kw, standby_kw=reactor_standby_kw, load=reactor.load);
  LunCo.Process.Buffer oxygen(step_time=step_time, capacity_kg=o2_tank_kg, start_kg=o2_start_kg, in_kg=reactor.give_kg, out_kg=breathed);
  LunCo.Process.SampledSensor hopper_gauge(step_time=step_time, period=5*step_time, resolution=hopper_kg/200, value=hopper.level_kg) "Level gauge, 10 kg steps by default";
  output Real solar_kw(unit="kW") = array_peak_kw*max(0, sin(2*pi*time/synodic_seconds)) "Array output";
  output Real demand_kw(unit="kW") = survival_kw + reactor_power.power_kw + hauler.power_kw "Bus load";
  output Real o2_days(unit="d") = oxygen.available_kg/max(crew*o2_per_crew_day, 1e-9) "Oxygen in store, in crew days";
  output Real balance_kg(unit="kg") = hauler.mined_kg - (hauler.onboard_kg + hopper.level_kg + hopper.spilled_kg
    + reactor.held_kg + reactor.residue_kg + oxygen.level_kg - oxygen.start_kg + oxygen.released_kg + oxygen.spilled_kg) "Zero when no mass is lost";
  discrete Real charge_kwh(unit="kW.h", start=battery_kwh, fixed=true) "In the battery";
  discrete Real curtailed_kwh(unit="kW.h", start=0, fixed=true) "Solar energy with nowhere to go";
  discrete Real unserved_kwh(unit="kW.h", start=0, fixed=true) "Demand the battery could not meet";
  discrete Real unmet_o2_kg(unit="kg", start=0, fixed=true) "Oxygen the crew needed and the store lacked";
  Real breathed(unit="kg") "Taken by the crew in this step";
protected
  constant Real pi = 3.141592653589793;
  Real net_kwh(unit="kW.h") "Energy gained in this step";
equation
  breathed = min(crew*o2_per_crew_day*step_time/86400, oxygen.available_kg);
  net_kwh = (solar_kw - demand_kw)*step_time/3600;
algorithm
  when sample(step_time, step_time) then
    charge_kwh := min(battery_kwh, max(0, pre(charge_kwh) + net_kwh));
    curtailed_kwh := pre(curtailed_kwh) + max(0, pre(charge_kwh) + net_kwh - battery_kwh);
    unserved_kwh := pre(unserved_kwh) + max(0, -(pre(charge_kwh) + net_kwh));
    unmet_o2_kg := pre(unmet_o2_kg) + crew*o2_per_crew_day*step_time/86400 - breathed;
    // Hysteresis: without the gap between reserve and resume the plant would start and
    // stop every step around one threshold.
    powered := if pre(powered) > 0.5 then (if charge_kwh > reserve_kwh then 1 else 0)
      else (if charge_kwh > resume_kwh then 1 else 0);
  end when;
  annotation(experiment(StartTime=0, StopTime=5102886, Interval=3600),
    Documentation(info="<html>
<p>Two lunar days at one-minute steps. In daylight the array runs the reactor and charges
the battery; after sunset production continues until the battery reaches
<code>reserve_kwh</code>, then the units stop and only survival load remains until the
battery is back above <code>resume_kwh</code>. Sweep <code>battery_kwh</code> or
<code>array_peak_kw</code> to see oxygen per lunar day against storage, or set
<code>reactor_up</code> to 0 for a breakdown.</p>
<p>Checks: <code>balance_kg</code>, <code>hopper.spilled_kg</code>,
<code>hopper.short_kg</code> and <code>unserved_kwh</code> stay at zero.</p>
</html>"));
end RegolithOxygenPlant;
