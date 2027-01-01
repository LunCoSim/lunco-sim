within LunCo.GNC;
function pulseShare "Share of a period for which a thruster that is only open or shut should blow, with the sign of the turn"
  // A valve that is either open or shut turns a hull gently by blowing for a part of each period only. The further the
  // hull is off, the longer the pulse; a pulse shorter than `least` is not worth opening the valve for.
  input Real off "Error, its rate counted in";
  input Real dead "Error up to which nothing is done";
  input Real full "Error from which pulses are as long as they get";
  input Real least "Shortest pulse, as a share of the period";
  input Real most = 1 "Longest pulse; below 1 the feed line fills again between pulses";
  output Real share "-1..1";
algorithm
  share := if abs(off) <= dead then 0 elseif off > 0 then -max(least, min(most, off/full)) else max(least, min(most, -off/full));
end pulseShare;
