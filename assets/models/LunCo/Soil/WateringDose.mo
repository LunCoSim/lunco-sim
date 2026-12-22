within LunCo.Soil;
model WateringDose "Marked watering events turned into a watering rate"
  parameter Real step_time(unit="s", min=1e-3) = 0.5 "Time between updates";
  parameter Real dose(unit="mm", min=0) = 10.125 "Water one event gives the soil";
  parameter Real infiltration_time(unit="s", min=1e-3) = 1.6 "Time constant for the water to soak in";
  input Real watering(unit="1") = 0 "Watering events so far; each increase gives one dose";
  input Real active(unit="1") = 1 "1 applies events; 0 counts them without watering";
  output Real irrigation(unit="mm/d") = pre(ponded)*min(1, step_time/infiltration_time)*86400/step_time
    "Watering rate into the soil";
  discrete Real ponded(unit="mm", start=0, fixed=true) "Water given but not yet soaked in";
  discrete Real seen(unit="1", start=0, fixed=true) "Events already applied";
algorithm
  when sample(step_time, step_time) then
    ponded := pre(ponded) - irrigation*step_time/86400
      + (if active > 0.5 then dose*max(0, watering - pre(seen)) else 0);
    seen := max(pre(seen), watering);
  end when;
end WateringDose;
