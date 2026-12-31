within LunCo.Acoustics;
function octaveShare "Power of one octave band of a rocket's noise, against the band at the peak"
  input Real ratio "Middle frequency of the band over the frequency of the peak";
  output Real share;
algorithm
  // Above the peak the measured bands of a launch fall by 10 dB for ten times the frequency, the mark of shocks in
  // the sound (Kellison et al. 2024, Artemis I). Below it they fall by 15 dB for a tenth: read from the same spectra.
  // 1.176 puts the top of the sum at a ratio of 1.
  share := 1.96/((1.176*max(1e-3, ratio))^(-1.5) + 1.176*max(1e-3, ratio));
end octaveShare;
