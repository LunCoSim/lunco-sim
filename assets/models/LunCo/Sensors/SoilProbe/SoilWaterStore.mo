within LunCo.Sensors.SoilProbe;
model SoilWaterStore "Relative wetness of the soil around one probe"
  parameter Real period(unit="s", min=1e-3) = 0.5 "Step of the soil state";
  parameter Real initial_wetness(min=0, max=1) = 0.226 "Wetness at the start, 0 dry to 1 saturated";
  parameter Real base_wetness(min=0, max=1) = 0.226 "Wetness the soil drains back to";
  parameter Real watering_dose(min=0) = 0.45 "Wetness added by one watering event";
  parameter Real infiltration_time(unit="s", min=1e-3) = 1.6 "Time constant for applied water to reach the probe";
  parameter Real drainage_time(unit="s", min=1e-3) = 1800 "Time constant for drainage back to the base wetness";
  input Real watering_seq = 0 "Watering events so far; each increase applies one dose";
  input Real active = 1 "1 applies watering events; 0 records them without wetting the soil";
  output Real wetness = soil "Soil wetness at the probe, 0 to 1";
  discrete Real soil(start=initial_wetness, fixed=true) "Wetness at the probe";
  discrete Real ponded(start=0, fixed=true) "Applied water not yet at the probe";
  discrete Real seen(start=0, fixed=true) "Watering events already applied";
protected
  Real arriving "Water reaching the probe this step";
equation
  arriving = pre(ponded)*min(1, period/infiltration_time);
algorithm
  when sample(period, period) then
    seen := max(pre(seen), watering_seq);
    ponded := pre(ponded) - arriving + (if active > 0.5 then watering_dose*max(0, watering_seq - pre(seen)) else 0);
    soil := max(0, min(1, pre(soil) + arriving
      - (pre(soil) - base_wetness)*min(1, period/drainage_time)));
  end when;
end SoilWaterStore;
