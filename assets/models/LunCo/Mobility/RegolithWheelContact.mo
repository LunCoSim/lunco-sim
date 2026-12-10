within LunCo.Mobility;
model RegolithWheelContact
  "Load-prescribed quasi-steady wheel-soil reference for a coupled native axle solve"
  input Real normalLoad(unit="N", min=0);
  input Real patchLoad(unit="N", min=0);
  input Real radius(unit="m", min=0, start=0.465);
  input Real width(unit="m", min=0, start=0.28);
  input Real longitudinalVelocity(unit="m/s");
  input Real lateralVelocity(unit="m/s");
  input Real treadVelocity(unit="m/s");
  input Real pressureGradient(unit="Pa/m", min=0, start=980000);
  input Real cohesion(unit="Pa", min=0);
  input Real frictionAngle(unit="rad");
  input Real unitWeight(unit="N/m3", min=0)
    "Unit weight at depth; the uniform value when densityTransitionDepth is zero";
  input Real shearLength(unit="m", min=0, start=0.025);
  input Real treadFriction(min=0);
  input Real sideForceRatio(min=0)
    "Measured total side force divided by load, evaluated at the geometric yaw";
  input Real measuredSpeed(unit="m/s", min=0, start=1.07)
    "Lowest validated carriage speed";
  input Real surfaceUnitWeight(unit="N/m3", min=0)
    "Unit weight at the surface; equal to unitWeight for a uniform soil";
  input Real densityTransitionDepth(unit="m", min=0)
    "Depth scale b of the hyperbolic profile gamma(z) = unitWeight*(z+a)/(z+b); zero for a uniform soil";
  parameter Real renewalFloor(unit="m/s", min=1e-6)=0.1
    "Numerical regularization of contact renewal at zero motion";
  output Real longitudinalForce(unit="N");
  output Real lateralForce(unit="N");
  output Real sinkage(unit="m");
  output Real lateralDissipation(unit="W");
  output Real rollingMoment(unit="N.m") "Signed resisting moment in the forward-spin coordinate";
  output Real rollingMomentLimit(unit="N.m");
  output Real treadGainBound(unit="N.s/m") "Conservative gain of tread shear for the implicit solve";
  output Real effectiveUnitWeight(unit="N/m3")
    "Unit weight that gives the depth-integrated passive pressure over the sinkage";
  Real share;
  Real length(unit="m");
  Real carriageSpeed(unit="m/s");
  Real renewalSpeed(unit="m/s");
  Real shearCapacity(unit="N");
  Real treadLimit(unit="N");
  Real longitudinalSlip(unit="m/s");
  Real sideSlip(unit="m/s");
  Real slipSpeed(unit="m/s") "Magnitude of the tread slip-velocity vector";
  Real mobilizedShear "Shear mobilized by the resultant slip displacement";
  Real mobilizedLateral "Lateral displacement that mobilizes passive side pressure";
  Real longitudinalShare "Slip direction cosine along the wheel heading";
  Real lateralShare "Slip direction cosine across the wheel heading";
  Real blend;
  Real rootKp;
  Real soilSide(unit="N");
  Real passiveSide(unit="N");
  Real measuredSide(unit="N");
  Real longitudinalDemand(unit="N");
  Real lateralDemand(unit="N");
  Real extraSide(unit="N");
  Real projection;
  Real profileDeficit(unit="m2")
    "2*b*(z - b*ln(1 + z/b)): the profile's passive-pressure deficit, scaled by 1/(unitWeight - surfaceUnitWeight)";
equation
  assert(surfaceUnitWeight > 0 and surfaceUnitWeight <= unitWeight and densityTransitionDepth >= 0,
    "Regolith density profile requires 0 < surfaceUnitWeight <= unitWeight and a nonnegative transition depth");
  share = if noEvent(normalLoad > 0) then patchLoad/normalLoad else 0;
  // Bekker rigid wheel on a linear pressure-sinkage soil (n = 1). A driven
  // wheel in plastic regolith bears on its front arc only, so integrating
  // p = k*z(x) from the bottom dead centre to the entry point gives
  //   W = (2*sqrt(2)/3) * k * b * sqrt(r) * z^(3/2).
  // The earlier closed form applied the peak pressure over the whole chord,
  // which carried three times this load at a given sinkage.
  sinkage = if noEvent(normalLoad > 0) then
    min(radius,(3*normalLoad/(2*sqrt(2)*pressureGradient*width*sqrt(radius)))^(2.0/3.0)) else 0;
  // Front-arc contact length from the entry point to the bottom dead centre.
  length = sqrt(2*radius*sinkage);
  // Carrier's hyperbolic density profile, gamma(s) = gd*(s+a)/(s+b) with
  // a = b*gs/gd, written as gd*(1 - (b-a)/(s+b)). The passive pressure needs
  // integral(gamma(s)*s) = gd*z^2/2 - (gd-gs)*b*(z - b*ln(1+z/b)), using
  // gd*(b-a) = b*(gd-gs). The series branch avoids cancellation when z << b.
  profileDeficit = if noEvent(densityTransitionDepth <= 0 or sinkage <= 0) then 0
    elseif noEvent(sinkage < 1e-4*densityTransitionDepth) then
      sinkage^2 - 2*sinkage^3/(3*densityTransitionDepth)
    else 2*densityTransitionDepth*(sinkage - densityTransitionDepth*log(1 + sinkage/densityTransitionDepth));
  effectiveUnitWeight = if noEvent(densityTransitionDepth <= 0 or sinkage <= 0) then
      (if noEvent(densityTransitionDepth <= 0) then unitWeight else surfaceUnitWeight)
    else unitWeight - (unitWeight - surfaceUnitWeight)*profileDeficit/sinkage^2;
  carriageSpeed = sqrt(longitudinalVelocity^2 + lateralVelocity^2);
  renewalSpeed = max(renewalFloor, max(carriageSpeed, abs(treadVelocity)));
  shearCapacity = share*(cohesion*width*length + normalLoad*tan(frictionAngle));
  treadLimit = min(shearCapacity, treadFriction*patchLoad);
  longitudinalSlip = treadVelocity-longitudinalVelocity;
  sideSlip = -lateralVelocity;
  // Janosi-Hanamoto shear follows the resultant slip displacement, and the
  // tread shear stress acts along the slip-velocity vector. A wheel that spins
  // while sliding sideways therefore turns its shear toward the rolling
  // direction instead of holding the full side resistance; pure longitudinal
  // or pure lateral slip reduces to the one-dimensional law.
  slipSpeed = sqrt(longitudinalSlip^2 + sideSlip^2);
  mobilizedShear = 1-exp(-slipSpeed*length/(shearLength*renewalSpeed));
  mobilizedLateral = 1-exp(-abs(sideSlip)*length/(shearLength*renewalSpeed));
  longitudinalShare = if noEvent(slipSpeed > 0) then abs(longitudinalSlip)/slipSpeed else 0;
  lateralShare = if noEvent(slipSpeed > 0) then abs(sideSlip)/slipSpeed else 0;
  blend = min(1, carriageSpeed/measuredSpeed)^2*(3-2*min(1, carriageSpeed/measuredSpeed));
  rootKp = tan(0.7853981633974483 + frictionAngle/2);
  soilSide = min(treadLimit, shearCapacity*mobilizedShear)*lateralShare;
  passiveSide = share*length*sinkage*rootKp*
    (0.5*effectiveUnitWeight*sinkage*rootKp + 2*cohesion)*mobilizedLateral;
  measuredSide = patchLoad*sideForceRatio;
  longitudinalDemand = noEvent(sign(longitudinalSlip))*treadLimit*mobilizedShear*longitudinalShare;
  lateralDemand = noEvent(sign(sideSlip))*((1-blend)*soilSide + blend*min(treadLimit,measuredSide));
  // The measured force is total resistance. Only its part beyond admissible tread
  // shear is assigned to soil displacement, so it is never added twice.
  extraSide = noEvent(sign(sideSlip))*((1-blend)*passiveSide + blend*max(0,measuredSide-treadLimit));
  projection = if noEvent(longitudinalDemand^2+lateralDemand^2 > treadLimit^2) then
    treadLimit/sqrt(longitudinalDemand^2+lateralDemand^2) else 1;
  longitudinalForce = longitudinalDemand*projection;
  lateralForce = lateralDemand*projection + extraSide;
  lateralDissipation = -lateralForce*lateralVelocity;
  // Bekker compaction resistance per unit advance, b*k*z^2/2, for a linear
  // pressure-sinkage law. The equivalent normal-pressure moment opposes wheel
  // roll while the contact force remains the tangential shear reaction.
  rollingMomentLimit = share*radius*width*pressureGradient*sinkage^2/2;
  rollingMoment = rollingMomentLimit*treadVelocity/sqrt(treadVelocity^2+renewalFloor^2);
  treadGainBound = (3*treadLimit+shearCapacity)*length/(shearLength*renewalFloor) + rollingMomentLimit/(radius*renewalFloor);
end RegolithWheelContact;
