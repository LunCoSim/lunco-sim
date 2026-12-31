within LunCo.Acoustics;
function nextRandom "Next number of a repeatable random row: the same on every computer"
  input Real last "Whole number from 1 to 2147483646";
  output Real next;
algorithm
  // Lehmer's generator with 48271 (Park, Miller and Stockmeyer 1993). Products stay below 2^53, so doubles hold them exactly.
  next := 48271*last - 2147483647*floor(48271*last/2147483647);
end nextRandom;
