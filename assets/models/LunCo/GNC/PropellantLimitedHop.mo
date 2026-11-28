within LunCo.GNC;

// Vertical hop guidance limited by the propellant actually on board.
//
// Ascent burns at full thrust until the Tsiolkovsky delta-v still available
// above a landing reserve only just covers a safe landing from the apex the
// current state already implies. The landing budget is a free fall from that
// apex followed by a constant-deceleration braking burn, including the gravity
// loss while braking. Descent follows the same braking profile down to the
// landing gear, so apex height is chosen by the propellant load and the
// engine, not by a fixed altitude.
//
// Every vehicle fact is an input wired in USD: gear height from an altimeter
// mounted at the footpad soles, body mass from physics, gravity from the
// environment, and propellant, exhaust velocity and thrust from the propulsion
// owner. Without a valid altimeter range the descent continues at the
// touchdown speed and `guidance_valid` reports the missing measurement. Gear
// contact ends the descent burn, as a touchdown probe cuts a lander engine.
model PropellantLimitedHop
  extends LunCo.Icons.Guidance;
  parameter Real braking_fraction = 0.75
    "Fraction of the net thrust deceleration the braking profile commands";
  parameter Real landing_margin = 1.0
    "Delta-v safety factor applied to the predicted landing budget";
  parameter Real reserve_kg(unit="kg") = 0.8
    "Propellant kept for attitude control, pad trim and final approach";
  parameter Real touchdown_speed_mps(unit="m/s") = 0.5
    "Descent rate commanded at the touchdown height";
  parameter Real velocity_gain(unit="1/s") = 2.4
    "Vertical velocity tracking gain";

  input Real altitude_m(unit="m") "Measured height of the footpad soles above the surface";
  input Real altitude_valid "1 when the altimeter range is a valid measurement";
  input Real contact "1 while the landing gear touches the surface";
  input Real vertical_speed_mps(unit="m/s") "Upward vertical speed";
  input Real gravity_mps2(unit="m/s2") "Local gravitational acceleration";
  input Real mass_kg(unit="kg") "Current vehicle mass including propellant";
  input Real propellant_kg(unit="kg") "Usable propellant on board";
  input Real exhaust_velocity_mps(unit="m/s") "Effective exhaust velocity";
  input Real max_thrust_n(unit="N") "Maximum main-engine thrust";
  input Real ascend = 0 "1 commands the ascent phase, 0 descent";

  output Real thrust_request_n(unit="N") "Main-engine thrust request";
  output Real cutoff "1 once the ascent must end to keep the landing budget";
  output Real ascending "1 while the commanded ascent is still burning";
  output Real guidance_valid "1 while the descent profile has a valid altitude";
  output Real predicted_apex_m(unit="m") "Apex implied by the current state";
  output Real landing_delta_v_mps(unit="m/s") "Delta-v needed to land from the apex";
  output Real available_delta_v_mps(unit="m/s") "Delta-v above the landing reserve";
  output Real usable_propellant_kg(unit="kg") "Propellant above the landing reserve";

protected
  Real g "Bounded gravity";
  Real braking_decel "Deceleration commanded by the braking profile";
  Real fall_height "Apex height of the footpad soles above the surface";
  Real braking_speed "Speed at which braking begins after the free fall";
  Real desired_speed "Commanded upward speed during descent";
  Real profile_decel "Deceleration of the braking profile at the current speed";
equation
  g = max(0.01, gravity_mps2);
  braking_decel = max(0.01, braking_fraction*(max_thrust_n/max(1, mass_kg) - g));
  predicted_apex_m = altitude_m + max(0, vertical_speed_mps)^2/(2*g);
  fall_height = max(0, predicted_apex_m);
  // Free fall from the apex meets the constant-deceleration braking parabola.
  braking_speed = sqrt(2*g*braking_decel*fall_height/(g + braking_decel));
  landing_delta_v_mps = braking_speed*(braking_decel + g)/braking_decel + touchdown_speed_mps;
  usable_propellant_kg = propellant_kg - reserve_kg;
  available_delta_v_mps = exhaust_velocity_mps*log(max(1, mass_kg)
    /max(1, mass_kg - max(0, usable_propellant_kg)));
  cutoff = if available_delta_v_mps <= landing_margin*landing_delta_v_mps then 1 else 0;
  ascending = if ascend > 0.5 and cutoff < 0.5 then 1 else 0;
  guidance_valid = if altitude_valid > 0.5 then 1 else 0;

  // The braking profile arrives at the surface at the touchdown speed. Without
  // a valid range (beyond the sensor, or soles on the surface) the vehicle
  // descends at the touchdown speed.
  desired_speed = if guidance_valid < 0.5 then -touchdown_speed_mps
    else -sqrt(touchdown_speed_mps^2 + 2*braking_decel*max(0, altitude_m));
  // Along the profile v_d = -sqrt(v_td^2 + 2 a h), dv_d/dt = a v / v_d. Feeding
  // that deceleration forward removes the steady lag of the velocity loop.
  profile_decel = if guidance_valid < 0.5 then 0
    else braking_decel*max(0, min(1, vertical_speed_mps/desired_speed));
  thrust_request_n = if ascending > 0.5 then max_thrust_n
    else if ascend > 0.5 or contact > 0.5 then 0
    else max(0, min(max_thrust_n, mass_kg*(g + profile_decel
      + velocity_gain*(desired_speed - vertical_speed_mps))));
end PropellantLimitedHop;
