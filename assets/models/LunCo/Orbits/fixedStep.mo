within LunCo.Orbits;
function fixedStep "Advance a point-mass orbit by one step of a chosen integrator, in the orbit plane"
  input Integer method "1 Euler, 2 symplectic Euler, 3 velocity Verlet, 4 Runge-Kutta 4";
  input Real mu(unit = "m3/s2") "Gravitational parameter of the central body";
  input Real h(unit = "s") "Step";
  input Real x(unit = "m");
  input Real y(unit = "m");
  input Real vx(unit = "m/s");
  input Real vy(unit = "m/s");
  output Real x_next(unit = "m");
  output Real y_next(unit = "m");
  output Real vx_next(unit = "m/s");
  output Real vy_next(unit = "m/s");
protected
  Real pull "Acceleration per metre of position, 1/s2";
  Real ax1, ay1, ax2, ay2, ax3, ay3, ax4, ay4 "Accelerations at the four stages";
  Real vx2, vy2, vx3, vy3, vx4, vy4 "Velocities at the later stages";
algorithm
  pull := mu/(x*x + y*y)^1.5;
  ax1 := -pull*x;
  ay1 := -pull*y;
  if method == 1 then
    x_next := x + h*vx;
    y_next := y + h*vy;
    vx_next := vx + h*ax1;
    vy_next := vy + h*ay1;
  elseif method == 2 then
    vx_next := vx + h*ax1;
    vy_next := vy + h*ay1;
    x_next := x + h*vx_next;
    y_next := y + h*vy_next;
  elseif method == 3 then
    x_next := x + h*vx + 0.5*h*h*ax1;
    y_next := y + h*vy + 0.5*h*h*ay1;
    pull := mu/(x_next*x_next + y_next*y_next)^1.5;
    vx_next := vx + 0.5*h*(ax1 - pull*x_next);
    vy_next := vy + 0.5*h*(ay1 - pull*y_next);
  else
    vx2 := vx + 0.5*h*ax1;
    vy2 := vy + 0.5*h*ay1;
    pull := mu/((x + 0.5*h*vx)^2 + (y + 0.5*h*vy)^2)^1.5;
    ax2 := -pull*(x + 0.5*h*vx);
    ay2 := -pull*(y + 0.5*h*vy);
    vx3 := vx + 0.5*h*ax2;
    vy3 := vy + 0.5*h*ay2;
    pull := mu/((x + 0.5*h*vx2)^2 + (y + 0.5*h*vy2)^2)^1.5;
    ax3 := -pull*(x + 0.5*h*vx2);
    ay3 := -pull*(y + 0.5*h*vy2);
    vx4 := vx + h*ax3;
    vy4 := vy + h*ay3;
    pull := mu/((x + h*vx3)^2 + (y + h*vy3)^2)^1.5;
    ax4 := -pull*(x + h*vx3);
    ay4 := -pull*(y + h*vy3);
    x_next := x + h*(vx + 2*vx2 + 2*vx3 + vx4)/6;
    y_next := y + h*(vy + 2*vy2 + 2*vy3 + vy4)/6;
    vx_next := vx + h*(ax1 + 2*ax2 + 2*ax3 + ax4)/6;
    vy_next := vy + h*(ay1 + 2*ay2 + 2*ay3 + ay4)/6;
  end if;
end fixedStep;
