within LunCo.Storage;

// Where the liquid is. It has three places: against the lower end, against the upper end, and loose in between,
// as a film on the wall and as drops. A push drives the loose part to an end; without one it leaves again.
// Lateral motion of the gathered part is the usual pendulum of a round tank (NASA SP-106, Abramson, 1966).
model TankLiquid "Liquid that floats, settles and sloshes in a round upright tank, in any acceleration"
  extends LunCo.Icons.Storage;
  parameter Real pace = 1 "Seconds of the liquid's motion in each second of the simulation; 0 holds it still";
  parameter Real radius_m(unit = "m") = 4.4;
  parameter Real height_m(unit = "m") = 18 "Of the round part; domes are left out";
  parameter Real density(unit = "kg/m3") = 1140 "Default: oxygen near 91 K";
  parameter Real surface_tension(unit = "N/m") = 0.0132 "Default: oxygen near 91 K";
  parameter Real damping = 0.05 "Of the sloshing, share of critical: about 0.001 to 0.01 in a bare tank, 0.02 to 0.1 with ring baffles";
  parameter Real splash = 0.1 "Share of the energy of the falling liquid that becomes waves";
  parameter Real settling = 1 "How fast falling liquid comes to rest at the end, against a uniform cloud that falls without rebound";
  parameter Real hold_bond = 10 "Bond number under which surface tension pulls the liquid off the end along the wall";
  parameter Real cover_m(unit = "m") = 0.3 "Liquid wanted over the outlet, so that no gas is drawn in";
  parameter Real rest(min = 0, max = 1) = 0.95 "Share that has to lie there: in a tank that is nearly full a little of the liquid covers the outlet long before the rest has come down";
  parameter Real diffuser_m(unit = "m") = 1.5 "Radius of the plate over the opening in the lower end: it slows what comes in and keeps gas out of what leaves";
  parameter Real shown_mps(unit = "m/s") = 3 "The picture's currents run no faster than this, for each second of the simulation: faster they would flicker";
  parameter Real lower_start(min = 0, max = 1) = 0 "Share at the lower end at the start";
  parameter Real upper_start(min = 0, max = 1) = 0 "Share at the upper end at the start";
  parameter Real stir_start_mps(unit = "m/s") = 0.01 "How fast the liquid moves about at the start";
  input Real mass_kg(unit = "kg") = 100000 "Of the liquid; its owner is the model that fills and drains the tank";
  input Real flow_kgs(unit = "kg/s") = 0 "What comes in through the opening in the lower end; below 0 it leaves. Mass_kg has to follow it";
  input Real accel_x(unit = "m/s2") = 0 "Acceleration of the tank as an accelerometer on it reads: thrust and drag, without gravity";
  input Real accel_y(unit = "m/s2") = 0 "The same along the axis: a push to the upper end is above 0";
  input Real accel_z(unit = "m/s2") = 0;
  output Real lower(start = lower_start, fixed = true) "Share of the liquid that lies at the lower end";
  output Real upper(start = upper_start, fixed = true) "Share that lies at the upper end";
  output Real loose "Share in between: film on the wall and drops";
  output Real lower_m(unit = "m") "Depth of the liquid at the lower end";
  output Real upper_m(unit = "m");
  output Real film_m(unit = "m") "Thickness of the film, where there is one";
  output Real drop_m(unit = "m") "Radius of each of the 16 drops that are drawn: together they hold what is loose and not in the film";
  output Real fall_mps(unit = "m/s", start = 0, fixed = true) "Speed of the loose liquid along the axis";
  output Real wave_m(unit = "m", start = 0, fixed = true) "Height of the waves";
  output Real tilt_x "Slope of the surface";
  output Real tilt_z;
  output Real ring_sin "Phase of the wave that goes in rings";
  output Real ring_cos;
  output Real saddle_sin "Phase of the wave with two crests round the wall";
  output Real saddle_cos;
  output Real period_s(unit = "s") "Of the slowest sideways slosh";
  output Real bond "Weight of the liquid against its surface tension";
  output Real swell_m(unit = "m") "How high the liquid wells up over the opening; below 0 the dip over it while it drains";
  output Real current(start = 0, fixed = true) "Currents in the gathered liquid: 1 as strong as an inlet drives them at 0.05 m/s, below 0 towards an outlet";
  output Real current_m(unit = "m", start = 0, fixed = true) "How far they have carried the liquid, for the picture";
  output Real covered_m(unit = "m") "Liquid over the outlet in the middle of the lower end, under the deepest trough";
  output Real covered "1 when that is enough, and the liquid has come down, to draw it without gas";
  output Real com_x_m(unit = "m") "Centre of mass, from the middle of the tank";
  output Real com_y_m(unit = "m");
  output Real com_z_m(unit = "m");
  output Real force_x(unit = "N") "Force of the liquid on the tank";
  output Real force_y(unit = "N");
  output Real force_z(unit = "N");
protected
  constant Real pi = 3.141592653589793;
  constant Real k1 = 1.8412 "Zeros of the slopes of the Bessel functions J1, J0 and J2: the modes of a round tank";
  constant Real k0 = 3.8317;
  constant Real k2 = 3.0542;
  Real entry_mps "Mean speed under the edge of the plate", fresh;
  Real depth_m, gap_m, g, pull1, pull0, pull2, w1, w0, w2;
  Real to_lower, to_upper, off_lower, off_upper, need, creep, in_drops, volume, moving, drag;
  Real energy(start = 0.5*stir_start_mps^2, fixed = true) "Of the waves and of the drops that move about, for each kg";
  Real ring(start = 0, fixed = true), saddle(start = 0.7, fixed = true);
  Real x(start = 0, fixed = true), z(start = 0, fixed = true), vx(start = 0, fixed = true), vz(start = 0, fixed = true);
equation
  assert(radius_m > 0 and height_m > 0 and density > 0 and surface_tension >= 0 and pace >= 0,
    "TankLiquid requires a positive size and density, and a pace and surface tension of at least 0");
  assert(lower_start >= 0 and upper_start >= 0 and lower_start + upper_start <= 1,
    "TankLiquid requires shares at the start that add up to at most 1");
  volume = max(0, mass_kg)/density;
  depth_m = max(1e-4, min(height_m, volume/(pi*radius_m^2)));
  gap_m = max(0.02*height_m, height_m - depth_m);
  g = noEvent(abs(accel_y));
  bond = density*g*radius_m^2/max(1e-9, surface_tension);
  loose = max(0, 1 - lower - upper);

  // The loose liquid falls through the tank. What it loses to the walls limits it to the speed of a free fall
  // through the whole gap, so under a steady push loose = 1/cosh(t/sqrt(2*gap/g))^2: 95 % lie after 2.2 free falls.
  // Liquid that has just left an end is at rest, which slows the mean of what is loose.
  drag = noEvent(abs(fall_mps))*fall_mps/(2*gap_m) + fall_mps*(off_lower + off_upper)/(loose + 0.02);
  der(fall_mps) = pace*(-accel_y - drag);
  to_lower = settling*loose*max(0, -fall_mps)/gap_m;
  to_upper = settling*loose*max(0, fall_mps)/gap_m;
  // It leaves an end when the push is too weak to hold it against its own motion and its surface tension.
  creep = sqrt(2*max(0, energy)) + sqrt(surface_tension/(density*radius_m));
  need = max(0, energy)/gap_m + hold_bond*surface_tension/(density*radius_m^2);
  off_lower = lower*(max(0, 1 - max(0, accel_y)/need)*creep/height_m + sqrt(max(0, -accel_y)/(2*gap_m)));
  off_upper = upper*(max(0, 1 - max(0, -accel_y)/need)*creep/height_m + sqrt(max(0, accel_y)/(2*gap_m)));
  der(lower) = pace*(to_lower - off_lower);
  der(upper) = pace*(to_upper - off_upper);

  // Slosh modes, with the stiffness that surface tension adds.
  pull1 = g + surface_tension*(k1/radius_m)^2/density;
  pull0 = g + surface_tension*(k0/radius_m)^2/density;
  pull2 = g + surface_tension*(k2/radius_m)^2/density;
  w1 = sqrt(k1/radius_m*pull1*tanh(k1*depth_m/radius_m));
  w0 = sqrt(k0/radius_m*pull0*tanh(k0*depth_m/radius_m));
  w2 = sqrt(k2/radius_m*pull2*tanh(k2*depth_m/radius_m));
  period_s = 2*pi/w1;
  der(energy) = pace*(splash*(to_lower + to_upper)*0.5*fall_mps^2 - 2*damping*w0*energy) + pace*splash*max(0, flow_kgs)/max(1, mass_kg)*0.5*entry_mps^2;
  // Through the opening: the plate spreads the flow, and its speed would lift the surface as high as a fountain.
  entry_mps = noEvent(abs(flow_kgs))/(density*pi*diffuser_m^2);
  fresh = lower*(if noEvent(flow_kgs >= 0) then 1 else -1)*min(1, entry_mps/0.05);
  swell_m = (if noEvent(flow_kgs >= 0) then 1 else -1)*min(0.22*min(lower_m, radius_m), entry_mps^2/(2*max(1e-6, max(0, accel_y))));
  // A current lasts until it has turned over the tank about once.
  der(current) = pace*(fresh - current)*max(entry_mps, 0.01)/radius_m;
  der(current_m) = noEvent(abs(current))*min(shown_mps, pace*max(entry_mps, 0.01));
  der(ring) = pace*w0;
  der(saddle) = pace*w2;
  // The part that moves sideways; the rest goes with the tank.
  moving = (1 - loose)*radius_m*tanh(k1*depth_m/radius_m)/(2.199*depth_m);
  der(x) = pace*vx;
  der(z) = pace*vz;
  der(vx) = pace*(-w1^2*x - 2*damping*w1*vx - accel_x);
  der(vz) = pace*(-w1^2*z - 2*damping*w1*vz - accel_z);

  // Shape. A wave in rings of height a holds 0.162*density*pull*a^2 for each m2.
  lower_m = depth_m*lower;
  upper_m = depth_m*upper;
  der(wave_m) = pace*w0*(min(min(0.4*radius_m, depth_m), sqrt(max(0, energy)*depth_m/(0.162*pull0)))*(1 - loose) - wave_m);
  tilt_x = 0.8*tanh(w1^2*x/pull1/0.8);
  tilt_z = 0.8*tanh(w1^2*z/pull1/0.8);
  in_drops = min(0.6, 0.15 + 0.45*(1 - 1/(1 + energy/(gap_m*1e-5))));
  film_m = radius_m*(1 - sqrt(max(0.02, 1 - (1 - in_drops)*depth_m/gap_m*min(1, gap_m/height_m))));
  drop_m = (3*in_drops*loose*volume/(4*pi*16))^(1/3);
  ring_sin = sin(ring);
  ring_cos = cos(ring);
  saddle_sin = sin(saddle);
  saddle_cos = cos(saddle);
  covered_m = max(0, lower_m - wave_m + min(0, swell_m));
  covered = noEvent(if covered_m >= cover_m and lower >= rest then 1 else 0);

  // What the ship feels.
  com_x_m = moving*radius_m*0.8*tanh(x/(0.8*radius_m));
  com_z_m = moving*radius_m*0.8*tanh(z/(0.8*radius_m));
  com_y_m = 0.5*(upper*(height_m - upper_m) - lower*(height_m - lower_m) + loose*(lower_m - upper_m));
  force_x = mass_kg*(moving*(w1^2*x + 2*damping*w1*vx) - (1 - loose - moving)*accel_x);
  force_z = mass_kg*(moving*(w1^2*z + 2*damping*w1*vz) - (1 - loose - moving)*accel_z);
  force_y = mass_kg*(-(lower + upper)*accel_y + loose*drag + (to_lower + to_upper - off_lower - off_upper)*fall_mps);
end TankLiquid;
