within LunCo.Effects;
function latticeNoise "Smooth noise between 0 and 1 with one random value at each whole-number point; repeats after 289"
  input Real x, y, z;
  output Real value;
protected
  Real i, j, k, u, v, w, a, b, aa, ba, ab, bb;
algorithm
  i := floor(x); j := floor(y); k := floor(z);
  u := x - i; v := y - j; w := z - k;
  u := u*u*(3 - 2*u); v := v*v*(3 - 2*v); w := w*w*(3 - 2*w);
  i := i - 289*floor(i/289);
  j := j - 289*floor(j/289);
  k := k - 289*floor(k/289);
  a := latticeMix(i) + j;
  b := latticeMix(i + 1) + j;
  aa := latticeMix(a) + k; ba := latticeMix(b) + k;
  ab := latticeMix(a + 1) + k; bb := latticeMix(b + 1) + k;
  value := (
    (1 - w)*((1 - v)*((1 - u)*latticeMix(aa) + u*latticeMix(ba)) + v*((1 - u)*latticeMix(ab) + u*latticeMix(bb)))
    + w*((1 - v)*((1 - u)*latticeMix(aa + 1) + u*latticeMix(ba + 1)) + v*((1 - u)*latticeMix(ab + 1) + u*latticeMix(bb + 1))))/288;
end latticeNoise;
