within LunCo.Process;
model StepLoad "Electric side of one unit: power from a load share, energy, running hours and starts"
  parameter Real step_time(unit="s", min=1e-3) = 60 "Step of the unit";
  parameter Real rated_kw(unit="kW", min=0) = 1 "Power at full load";
  parameter Real standby_kw(unit="kW", min=0) = 0 "Power while idle";
  input Real load "Load share, 0 to 1";
  output Real power_kw(unit="kW") = standby_kw + (rated_kw - standby_kw)*max(0, min(1, load)) "Electric power";
  discrete Real energy_kwh(unit="kW.h", start=0, fixed=true) "Energy since the start";
  discrete Real run_hours(unit="h", start=0, fixed=true) "Time with load above zero";
  discrete Real starts(start=0, fixed=true) "Times the load rose from zero";
  discrete Real running(start=0, fixed=true) "1 while the load is above zero";
algorithm
  when sample(step_time, step_time) then
    running := if load > 0 then 1 else 0;
    energy_kwh := pre(energy_kwh) + power_kw*step_time/3600;
    run_hours := pre(run_hours) + running*step_time/3600;
    starts := pre(starts) + (if running > pre(running) then 1 else 0);
  end when;
end StepLoad;
