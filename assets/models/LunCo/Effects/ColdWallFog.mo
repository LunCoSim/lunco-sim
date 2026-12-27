within LunCo.Effects;

// Damp air that touches a cold wall leaves its water there as frost. Mixed with the
// air round it, it is colder than that air but still damp, and the water it cannot
// hold as vapour condenses. The layer of cooled air falls down the wall by its own
// weight; in flight the air stream sweeps it along.
model ColdWallFog "Fog that damp air makes on the wall of a tank of cold propellant"
  parameter Real wall_m(unit = "m") = 61.5 "Length of the cold wall when the tank is full, along the stream";
  parameter Real cold_share = 0.35 "Share of fully cooled air in the mix that holds the most fog: the peak of the mixing curve for a wall near 110 K";
  parameter Real spread = 0.1 "Widening of the fog past the wall, metres for each metre: usual for a jet along a wall";
  parameter Real thinnest_air_pa(unit = "Pa") = 1000 "Air pressure below which the model gives no fog: it is out of the range of the relations used here";
  parameter Real least_chill(unit = "K") = 5 "Wall temperature below the air's from which the layer forms";
  input Real wall_k(unit = "K") = 110 "Surface of the frost. Default: a little above the boiling points of oxygen, 90 K, and methane, 112 K";
  input Real wetted = 1 "Share of the wall that has cold propellant behind it";
  input Real air_k(unit = "K") = 295.15 "Temperature of the air round the tank";
  input Real humidity = 0.65 "Relative humidity of that air";
  input Real air_pressure_pa(unit = "Pa") = 101325;
  input Real speed(unit = "m/s") = 0 "Speed through the air along the hull";
  input Real wind_x(unit = "m/s") = 0 "Wind across the hull in its own axes, the way the air moves";
  input Real wind_z(unit = "m/s") = 0;
  output Real fog_per_m(unit = "1/m") "Light lost in each metre of the thickest fog";
  output Real water_g_m3(unit = "g/m3") "Liquid water in the thickest fog";
  output Real layer_m(unit = "m") "Thickness of the layer of cooled air at the wall's lower end";
  output Real stream_mps(unit = "m/s") "Speed of the fog along the hull, towards the tail";
  output Real edge "Share of the layer's thickness that holds fog, from the wall";
  output Real trail_m(unit = "m") "How far the fog lasts past the wall";
  output Real breeze_x_mps(unit = "m/s") = wind_x;
  output Real breeze_z_mps(unit = "m/s") = wind_z;
  output Real fall_phase_sin "Way of the fog down the hull, as an angle that turns once in 1024 m";
  output Real fall_phase_cos;
  output Real drift_phase_sin "Way of the breeze, as an angle that turns once in 1024 m";
  output Real drift_phase_cos;
protected
  constant Real pi = 3.141592653589793;
  constant Real gas(unit = "J/(kg.K)") = 287.05;
  constant Real cp(unit = "J/(kg.K)") = 1005 "Heat capacity of air";
  constant Real latent(unit = "J/kg") = 2.5e6 "Heat that condensing water gives off";
  constant Real prandtl = 0.71;
  Real fall_way(unit = "m", start = 0, fixed = true);
  Real drift_way(unit = "m", start = 0, fixed = true);
  Real present "1 where there is air, a cold wall and propellant behind it";
  Real pressure, warm_k, chill_k, vapour, warm_full, warm_slope, mix_k, mix_full, mix_slope, water, thin_share;
  Real viscosity, wall, grashof, fall_mps, fall_layer_m, swept_mps, swept_layer_m;
equation
  assert(wall_m > 0 and spread > 0 and cold_share > 0 and cold_share < 1,
    "ColdWallFog requires a positive wall length and spread, and a cold share between 0 and 1");
  assert(noEvent(air_k >= 150 and wall_k >= 20 and humidity >= 0 and humidity <= 1),
    "ColdWallFog requires air of at least 150 K, a wall of at least 20 K and a humidity from 0 to 1");
  present = noEvent(if air_pressure_pa >= thinnest_air_pa and air_k - wall_k >= least_chill then 1 else 0);
  pressure = max(thinnest_air_pa, air_pressure_pa);
  // Water in the air, kg for each kg. Saturation pressure: the Magnus formula.
  vapour = 0.622*humidity*610.94*exp(17.625*(air_k - 273.15)/(air_k - 30.11))/pressure;
  // Air stopped against the hull is warmed by its own speed, with a recovery factor of 0.89.
  warm_k = air_k*(1 + 0.178*speed^2/(1.4*gas*air_k));
  chill_k = max(least_chill, warm_k - wall_k);
  warm_full = 0.622*610.94*exp(17.625*(warm_k - 273.15)/(warm_k - 30.11))/pressure;
  warm_slope = warm_full*4283.6/(warm_k - 30.11)^2;
  // The mix with the most fog. Condensing warms the mix, which the divisor allows for.
  mix_k = warm_k - cold_share*chill_k;
  mix_full = 0.622*610.94*exp(17.625*(mix_k - 273.15)/(mix_k - 30.11))/pressure;
  mix_slope = mix_full*4283.6/(mix_k - 30.11)^2;
  water = max(0, ((1 - cold_share)*vapour - mix_full)/(1 + latent/cp*mix_slope));
  water_g_m3 = present*1000*water*pressure/(gas*mix_k)*max(0, min(1, wetted/0.05));
  // Light lost in that much water: Kunkel's fit to measured fogs, 144.7 W^0.88 for each km.
  fog_per_m = 0.1447*water_g_m3^0.88;
  // The thinnest mix that still holds fog: where the mixing line leaves the saturation curve, to first order.
  thin_share = noEvent(if chill_k*warm_slope > vapour + 1e-9
    then max(0.003, min(1, (warm_full - vapour)/(chill_k*warm_slope - vapour))) else 1);
  // Temperature in a turbulent layer goes with the seventh root of the distance from the wall.
  edge = (1 - thin_share)^7;
  // Still air: Eckert and Jackson's turbulent layer on a cold upright wall, NACA Report 1015, 1951.
  // In flight: the turbulent layer on a flat plate.
  viscosity = 1.716e-5*(air_k/273.15)^1.5*383.55/(air_k + 110.4)*gas*air_k/pressure;
  wall = max(1, wall_m*max(0, min(1, wetted)));
  grashof = 9.80665*max(least_chill, air_k - wall_k)/(0.5*(air_k + wall_k))*wall^3/viscosity^2;
  fall_layer_m = 0.565*wall*grashof^(-0.1)*prandtl^(-8/15)*(1 + 0.494*prandtl^(2/3))^0.1;
  // The fog rides at 0.3 of the layer's reference speed: its speed profile, weighted with the fog.
  fall_mps = 0.3*1.185*viscosity/wall*sqrt(grashof)/sqrt(1 + 0.494*prandtl^(2/3));
  swept_mps = 0.7*max(0, speed);
  swept_layer_m = 0.37*wall*(max(1, speed)*wall/viscosity)^(-0.2);
  stream_mps = (fall_mps^3 + swept_mps^3)^(1/3);
  layer_m = present*(fall_layer_m*fall_mps + swept_layer_m*swept_mps)/(fall_mps + swept_mps);
  // Past the wall the layer takes in dry air. The fog is gone when its mean mix, an eighth of
  // fully cooled air, has thinned to the thinnest that holds fog.
  trail_m = min(80, layer_m*max(0, 0.125/thin_share - 1)/spread);
  der(fall_way) = stream_mps;
  der(drift_way) = sqrt(wind_x^2 + wind_z^2);
  fall_phase_sin = sin(2*pi*fall_way/1024);
  fall_phase_cos = cos(2*pi*fall_way/1024);
  drift_phase_sin = sin(2*pi*drift_way/1024);
  drift_phase_cos = cos(2*pi*drift_way/1024);
end ColdWallFog;
