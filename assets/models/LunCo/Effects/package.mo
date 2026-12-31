within LunCo;
package Effects "What is seen of hot, dusty or damp air: the state that the shared volume shaders draw"
  annotation(Documentation(info = "<html>
<p>Each model gives the numbers one shader in <code>assets/shaders</code> draws. The
outputs are for the eye: no model here puts a force on anything.</p>
<ul>
<li><code>EntryShockLayer</code>, for <code>entry_glow.wesl</code>: heating at the
stagnation point (Sutton and Graves), the direction of the air stream in the vehicle's
axes, and the light of the hot air.</li>
<li><code>HeatShieldTile</code>, for the glow of the hull in <code>entry_glow.wesl</code>:
temperature through one tile and the steel behind it.</li>
<li><code>GroundCloud</code>, for <code>smoke.wesl</code>: dust and steam that a jet raises
from the ground, in air.</li>
<li><code>VentPuff</code>, for <code>smoke.wesl</code>: the white cloud at an open vent in air that hardly moves.</li>
<li><code>VentPlume</code>, for <code>vent_plume.wesl</code>: cold gas that a vent blows
into passing air, for example on the side of a flying stage.</li>
<li><code>ColdWallFog</code>, for <code>mist.wesl</code>: the fog that damp air makes on a
cold tank wall.</li>
<li><code>CloudLumps</code>, the lumps of the cloud in <code>smoke.wesl</code>. This
model runs on the graphics card: <code>gen_shader_functions</code> makes the shader
module of it.</li>
</ul>
<p>A parameter described as set by eye has no source but pictures and films of real
flights. A value described as an assumption has no source yet. Everything else names
its source. In a vacuum the ground cloud and the fog are
zero: <code>LunCo.Propulsion.PlumeSurfaceInteraction</code> has the dust sheet of an
engine over an airless surface.</p>
</html>"));
end Effects;
