within LunCo.Soil.Examples;
model Season "Ninety days that reach both the drainage and the wilting limit"
  LunCo.Soil.WaterBucket bucket(rain=rain, runoff=0.1*rain, irrigation=irrigation, reference_et=et);
  LunCo.Soil.LayeredColumn column(rain=rain, runoff=0.1*rain, irrigation=irrigation, reference_et=et);
protected
  Real number(unit="1") = floor(time/86400 + 0.5) "Day, counted from 1 at the first update";
  Real rain(unit="mm/d") = if mod(number, 7) < 0.5 then 28 else 0;
  Real irrigation(unit="mm/d") = if mod(number, 5) < 0.5 then 6 else 0;
  Real et(unit="mm/d") = if number < 45 then 2.5 else 7.5;
  annotation(experiment(StopTime=7819200, Interval=21600));
end Season;
