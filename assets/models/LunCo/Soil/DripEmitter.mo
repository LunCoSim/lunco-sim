within LunCo.Soil;
model DripEmitter "One dripper: water given, the soil it wets and the watering rate it stands for"
  parameter Real step_time(unit="s", min=1e-3) = 1 "Time between updates";
  parameter Real deficit(unit="m3/m3", min=1e-6) = 0.052 "Rise in water content inside the wetted soil";
  parameter Real aspect(unit="1", min=1e-6) = 1.2 "Wetted depth divided by wetted radius";
  parameter Real area(unit="m2", min=1e-6) = 0.375 "Ground served by one dripper: row times dripper spacing";
  input Real discharge(unit="l/h") = 2 "Flow of an open dripper";
  input Real open(unit="1") = 1 "1 lets water through; 0 is a blocked or closed dripper";
  input Real watering(unit="1") = 0 "A new value starts a new watering with dry soil around the dripper";
  discrete Real volume(unit="l", start=0, fixed=true) "Water given since this watering started";
  discrete Real current(unit="1", start=0, fixed=true) "Watering the volume belongs to";
  output Real radius(unit="m") = (max(0, volume)/1000*3/(2*3.14159265358979*aspect*deficit))^(1/3)
    "Radius of the wetted half ellipsoid at the surface";
  output Real depth(unit="m") = aspect*radius "Depth of the wetted half ellipsoid";
  output Real irrigation(unit="mm/d") = 24*given/area "Watering rate over the ground it serves";
protected
  Real given(unit="l/h") = if open > 0.5 then max(0, discharge) else 0 "Flow that reaches the soil";
algorithm
  when sample(step_time, step_time) then
    volume := (if abs(watering - pre(current)) > 0.5 then 0 else pre(volume)) + given*step_time/3600;
    current := watering;
  end when;
  annotation(Documentation(info="<html><p>The wetted soil is a half ellipsoid with uniform
<code>deficit</code>: volume = (2 pi/3) radius^2 depth deficit. The shape and the deficit are
assumptions to calibrate, not a prediction for a given field.</p></html>"));
end DripEmitter;
