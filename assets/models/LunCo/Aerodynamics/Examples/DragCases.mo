within LunCo.Aerodynamics.Examples;

// Each fixed case has a force that can be worked out by hand: half the density
// times the coefficient, the area and the speed squared. The air is that of the
// 1976 standard at sea level, 1.225 kg/m3 and 340.294 m/s. The stage is the
// default one, 9 m wide and 70 m long: its circle is 63.617 m2, its side 630 m2.
model DragCases "The drag model against forces worked out by hand"
  constant Real pi = 3.141592653589793;
  parameter Real sea_density(unit = "kg/m3") = 1.225;
  parameter Real sea_sound(unit = "m/s") = 340.294;
  parameter Real fall_speed(unit = "m/s") = 100.0 "Of the stage that falls through the standard atmosphere";

  // Tail first, straight down at Mach 0.3. Table: 0.55.
  // 0.5*1.225*0.55*63.617*102.0882^2 = 223 354.5 N, upward.
  LunCo.Aerodynamics.SlenderBodyDrag subsonic(density = sea_density, sound_speed = sea_sound,
    velocity_y = -0.3*sea_sound);
  // The same at Mach 1, between the rows at 0.8 and 1.25:
  // 0.85 + 0.62*0.2/0.45 = 1.12556, so 5 078 746 N.
  LunCo.Aerodynamics.SlenderBodyDrag sonic(density = sea_density, sound_speed = sea_sound,
    velocity_y = -sea_sound);
  // Broadside at 50 m/s along world X: 0.5*1.225*0.7*630*2500 = 675 281.25 N
  // against the motion. The centre of pressure is 5 m ahead of the centre of mass,
  // so the torque is 3 376 406.25 N.m about world Z: the nose is pushed back.
  LunCo.Aerodynamics.SlenderBodyDrag broadside(density = sea_density, sound_speed = sea_sound,
    velocity_x = 50.0, pressure_centre = 5.0);
  // Standing still, turned a quarter turn about world Z so the nose points along
  // -X, in a wind of 20 m/s toward +X at 10 m. At 160 m the wind is
  // 20*16^(1/9.5) = 26.7781 m/s and blows along the hull:
  // 0.5*1.225*0.55*63.617*26.7781^2 = 15 367.48 N, downwind.
  LunCo.Aerodynamics.SlenderBodyDrag in_wind(density = sea_density, sound_speed = sea_sound,
    quat_w = 0.7071067811865476, quat_z = 0.7071067811865476, wind_x = 20.0, height_above_ground = 160.0);
  // The same at 1000 m, above the gradient height of 274.32 m, where the wind is
  // 20*27.432^(1/9.5) = 28.3417 m/s: 17 214.51 N.
  LunCo.Aerodynamics.SlenderBodyDrag above_gradient(density = sea_density, sound_speed = sea_sound,
    quat_w = 0.7071067811865476, quat_z = 0.7071067811865476, wind_x = 20.0, height_above_ground = 1000.0);
  // A fall tail first from 60 km to the ground, with the air of the standard
  // atmosphere at its height.
  LunCo.Aerodynamics.SlenderBodyDrag falling(density = air[3], sound_speed = sound,
    velocity_y = -fall_speed);
  Real air[3] = LunCo.Atmosphere.standardAtmosphere1976(height);
  Real sound(unit = "m/s") = LunCo.Atmosphere.speedOfSound1976(height);

  output Real worst "Largest relative difference of the fixed cases from the forces worked out by hand";
  output Real height(unit = "m") = 30000*(1 + cos(pi*time/120)) "Of the falling stage: 60 km at the start, the ground after 120 s";
  output Real falling_force(unit = "N") = falling.force_y "Air force on the falling stage, upward";
  output Real falling_mach = falling.mach;
equation
  worst = max({abs(subsonic.force_y/223354.535 - 1), abs(subsonic.mach/0.3 - 1),
    abs(sonic.force_y/5078746.23 - 1),
    abs(broadside.force_x/(-675281.25) - 1), abs(broadside.torque_z/3376406.25 - 1),
    abs(in_wind.force_x/15367.4786 - 1), abs(in_wind.airspeed/26.7780820 - 1),
    abs(above_gradient.force_x/17214.5122 - 1)});
  assert(worst < 1e-6, "SlenderBodyDrag differs from the forces worked out by hand");
  annotation(experiment(StartTime = 0, StopTime = 120, Interval = 1));
end DragCases;
