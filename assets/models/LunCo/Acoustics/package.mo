within LunCo;
package Acoustics "Sound of rockets, its way to a listener, and the shaking it and the engines cause"
  annotation(Documentation(info = "<html>
<p>Each model takes what other models of a scene already give (thrust, engines that burn,
speed, air load, place) and runs with the scene, in real time or for a recording.</p>
<ul>
<li><code>RocketNoise</code>: the sound power of a jet in octave bands, and what of it
reaches one listener: later, weaker, with its high tones lost in the air, and nothing
where there is no air.</li>
<li><code>SonicBoom</code>: the boom of a vehicle that comes in faster than sound: when it
reaches a listener on the ground, how strong it is, and its pressure over time.</li>
<li><code>HullVibration</code>: a hull that engines and air shake, and the motion of a
camera fixed to it.</li>
<li><code>GroundShake</code>: ground that a jet presses on, near or far, in air or on the
Moon: the pressure under the ship, the waves in the soil and the gas that blows past.</li>
<li><code>TripodShake</code>: a camera on the ground that sound, gas and soil shake.</li>
</ul>
<p>Apart from the boom, the models give levels and motion, not a waveform: a sound file is noise shaped to
the levels of the bands. A parameter described as assumed or set by eye has no source;
everything else names its source.</p>
</html>"));
end Acoustics;
