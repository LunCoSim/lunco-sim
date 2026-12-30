within LunCo.Effects;

// Heat moves through the thickness only. The outer face radiates to its
// surroundings; nothing cools the steel from inside.
model HeatShieldTile "One heat shield tile: outer face, depth of the tile, steel behind it"
  import LunCo.Effects.tileConductivity;
  parameter Real thickness_m(unit = "m") = 0.04 "Tile thickness. Default: assumption for a large vehicle";
  parameter Real tile_density(unit = "kg/m3") = 144 "NASA LI-900";
  parameter Real tile_heat(unit = "J/(kg.K)") = 628 "LI-900 at room temperature, held constant; assumption, no source";
  parameter Real emissivity = 0.88 "Of the tile's glass coating; assumption, no source";
  parameter Real steel_thickness_m(unit = "m") = 0.00397 "Hull behind the tile. Default: assumption";
  parameter Real steel_density(unit = "kg/m3") = 7900;
  parameter Real steel_heat(unit = "J/(kg.K)") = 500;
  parameter Real tile_fitted = 1 "1 with the tile, 0 where it is lost and the steel meets the stream";
  parameter Real heating_part = 1 "Heating at this place over that at the stagnation point";
  parameter Real start_k(unit = "K") = 290 "Temperature at the start";
  parameter Real surroundings_k(unit = "K") = 250 "Temperature the outer face radiates to";
  input Real heating_w_m2(unit = "W/m2") = 0 "Heating of a cold wall at the stagnation point";
  input Real pace = 1 "Model seconds for each simulated second, for a flight shown in time-lapse";
  output Real surface_k(unit = "K") "Outer face";
  output Real steel_k(unit = "K") "Steel behind the tile";
  output Real absorbed_w_m2(unit = "W/m2") "Heat that is not radiated away again";
protected
  constant Real stefan_boltzmann(unit = "W/(m2.K4)") = 5.670374419e-8;
  parameter Integer layers = 5;
  parameter Real depth(unit = "m") = thickness_m/layers;
  parameter Real layer_capacity(unit = "J/(m2.K)") = tile_density*tile_heat*depth;
  parameter Real steel_capacity(unit = "J/(m2.K)") = steel_density*steel_heat*steel_thickness_m;
  Real T[layers](each unit = "K", each start = start_k, each fixed = true);
  Real steel(unit = "K", start = start_k, fixed = true);
  Real inward[layers](each unit = "W/m2") "Heat out of each layer to the next, the last into the steel";
equation
  assert(thickness_m > 0 and tile_density > 0 and tile_heat > 0 and steel_thickness_m > 0,
    "HeatShieldTile requires a tile and a steel wall of positive thickness and heat capacity");
  assert(emissivity > 0 and emissivity <= 1, "HeatShieldTile requires an emissivity in (0,1]");
  assert(tile_fitted >= 0 and tile_fitted <= 1 and tile_fitted*(1 - tile_fitted) <= 0,
    "HeatShieldTile requires tile_fitted 0 or 1");
  surface_k = if tile_fitted > 0.5 then T[1] else steel;
  steel_k = steel;
  absorbed_w_m2 = heating_part*heating_w_m2 - emissivity*stefan_boltzmann*(surface_k^4 - surroundings_k^4);
  for i in 1:layers - 1 loop
    inward[i] = tileConductivity((T[i] + T[i + 1])/2)*(T[i] - T[i + 1])/depth;
  end for;
  inward[layers] = tileConductivity((T[layers] + steel)/2)*(T[layers] - steel)/(depth/2);
  der(T[1]) = pace*((if tile_fitted > 0.5 then absorbed_w_m2 else 0) - inward[1])/layer_capacity;
  for i in 2:layers loop
    der(T[i]) = pace*(inward[i - 1] - inward[i])/layer_capacity;
  end for;
  der(steel) = pace*(if tile_fitted > 0.5 then inward[layers] else absorbed_w_m2)/steel_capacity;
end HeatShieldTile;
