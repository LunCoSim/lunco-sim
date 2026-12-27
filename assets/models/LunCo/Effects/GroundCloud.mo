within LunCo.Effects;

// How thick the cloud gets and how fast is set from films of launches and
// landings, not from a law of erosion.
model GroundCloud "Dust and steam that a jet raises from the ground, in air"
  extends LunCo.Effects.CloudGrowth;
  parameter Real full_thrust_n(unit = "N") = 7.6e7 "Thrust that raises the full cloud. Default: 33 large engines";
  parameter Real reach_m(unit = "m") = 320 "Height from which the jet reaches the ground, by eye";
  parameter Real nozzle_radius_m(unit = "m") = 4.0 "Radius of the jet at the nozzles; of the whole cluster where jets merge";
  parameter Real jet_spread = 0.1 "Growth of the jet's radius for each metre: a round turbulent jet in still air";
  parameter Real flame_m(unit = "m") = 200 "Length of the flame at full thrust, by eye";
  parameter Real flame_luminance_cd_m2(unit = "cd/m2") = 1.25e5 "Luminance the flame gives the cloud round it at full thrust, by eye";
  parameter Real thinnest_air_pa(unit = "Pa") = 1000 "Air pressure below which nothing holds a cloud up. Assumption";
  input Real thrust_n(unit = "N") = 0 "Thrust that points at the ground";
  input Real height_m(unit = "m") = 0 "Height of the nozzles above the ground";
  input Real air_pressure_pa(unit = "Pa") = 101325;
  output Real jet_m(unit = "m") "Radius of the jet where it meets the ground; 0 when there is none";
  output Real splash_m(unit = "m") "Radius of the flame that spreads over the ground";
  output Real fire_luminance_cd_m2(unit = "cd/m2") "Light of the flame inside the cloud";
protected
  Real burning "Square root of the share of full thrust: the momentum of the jet goes with its thrust";
  Real near_ground "1 while the jet reaches the ground in full, 0 out of reach";
equation
  assert(full_thrust_n > 0 and reach_m > 0 and nozzle_radius_m > 0 and thinnest_air_pa > 0,
    "GroundCloud requires a positive full thrust, reach, nozzle radius and thinnest air");
  burning = sqrt(max(0, min(1, thrust_n/full_thrust_n)));
  near_ground = max(0, min(1, (reach_m - height_m)/(0.6*reach_m)));
  target = burning*near_ground*max(0, min(1, air_pressure_pa/thinnest_air_pa));
  jet_m = if noEvent(burning > 0 and height_m < reach_m) then nozzle_radius_m + jet_spread*max(0, height_m) else 0;
  splash_m = 0.5*max(0, flame_m*burning - max(0, height_m));
  fire_luminance_cd_m2 = burning*flame_luminance_cd_m2;
end GroundCloud;
