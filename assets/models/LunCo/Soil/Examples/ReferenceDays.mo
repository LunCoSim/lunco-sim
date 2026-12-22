within LunCo.Soil.Examples;
model ReferenceDays "One wet day, one hot day and one dripper, for the bucket and the column"
  // The profile is SoilGrids near Cenej, Serbia, upper 30 cm.
  parameter Real day(unit="s") = 86400 "Length of a day; tests shorten it";
  LunCo.Soil.WaterBucket bucket(step_time=day, field_capacity=93.25/300, wilting_point=62.05/300,
    rain=rain, runoff=runoff, irrigation=irrigation, reference_et=et, drainage_time=1e-3);
  LunCo.Soil.LayeredColumn column(step_time=day, rain=rain, runoff=runoff, irrigation=irrigation,
    reference_et=et, drainage_time=1e-3);
  LunCo.Soil.DripEmitter dripper(open=if time < 900.5 then 1 else 0);
  LunCo.Soil.DripEmitter blocked(open=0);
protected
  // Amounts are per simulated day, so a shortened day needs a higher rate.
  Real scale(unit="1") = 86400/day;
  Real wet(unit="1") = if time < 1.5*day then 1 else 0 "1 during the first day";
  Real rain(unit="mm/d") = 20*scale*wet;
  Real runoff(unit="mm/d") = scale*wet;
  Real irrigation(unit="mm/d") = 5*scale*wet;
  Real et(unit="mm/d") = scale*(if time < 1.5*day then 2 elseif time < 2.5*day then 50 else 0);
  annotation(experiment(StopTime=216000, Interval=900));
end ReferenceDays;
