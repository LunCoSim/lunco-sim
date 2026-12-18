within LunCo.Interfaces;

// Four scalar channels across a port-precision boundary.
//
// Modelica Real carries no storage precision; the USD wrapper that references
// this model declares one side `double` and the other `float`, which is the
// authored contract the connection validator enforces. Values pass through
// unchanged. Because one side is single precision in either direction, every
// value must be finite and inside the IEEE-754 single range; otherwise the
// simulation stops with the failing channel named instead of delivering an
// unrepresentable value.
model PrecisionBoundary
  constant Real single_max = 3.4028234663852886e38
    "Largest finite IEEE-754 single-precision magnitude";
  input Real u1 = 0 "Channel 1 value on the input side";
  input Real u2 = 0 "Channel 2 value on the input side";
  input Real u3 = 0 "Channel 3 value on the input side";
  input Real u4 = 0 "Channel 4 value on the input side";
  output Real y1 "Channel 1 value on the output side";
  output Real y2 "Channel 2 value on the output side";
  output Real y3 "Channel 3 value on the output side";
  output Real y4 "Channel 4 value on the output side";
equation
  // Each check is a level test at every evaluated point. The inputs change only
  // at communication points, so monitoring them as zero crossings would locate
  // nothing new and would re-correlate events on every input write.
  assert(noEvent(abs(u1) <= single_max), "PrecisionBoundary channel 1 exceeds the single-precision range");
  assert(noEvent(abs(u2) <= single_max), "PrecisionBoundary channel 2 exceeds the single-precision range");
  assert(noEvent(abs(u3) <= single_max), "PrecisionBoundary channel 3 exceeds the single-precision range");
  assert(noEvent(abs(u4) <= single_max), "PrecisionBoundary channel 4 exceeds the single-precision range");
  y1 = u1;
  y2 = u2;
  y3 = u3;
  y4 = u4;
end PrecisionBoundary;
