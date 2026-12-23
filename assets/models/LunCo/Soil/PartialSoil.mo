within LunCo.Soil;
partial model PartialSoil "Shared inputs, outputs and water budget of a soil profile"
  parameter Real step_time(unit="s", min=1e-3) = 86400 "Time between updates";
  parameter Real crop_coefficient(unit="1", min=0) = 1 "Crop water use relative to the reference";
  input Real rain(unit="mm/d") = 0 "Rainfall";
  input Real runoff(unit="mm/d") = 0 "Rain that leaves over the surface";
  input Real irrigation(unit="mm/d") = 0 "Watering that enters the soil";
  input Real capillary_rise(unit="mm/d") = 0 "Water rising from below, counted as entering at the top";
  input Real reference_et(unit="mm/d") = 0 "Reference evapotranspiration";
  output Real storage(unit="mm") "Water held in the profile";
  output Real water_content(unit="m3/m3") "Mean water content of the profile";
  output Real surface_content(unit="m3/m3") "Water content of the top layer, where a probe sits";
  output Real available(unit="mm") "Water plants can still take";
  output Real capacity(unit="mm") "Water plants can take from a profile at field capacity";
  discrete Real taken(unit="mm", start=0, fixed=true) "Water plants took in the last step";
  discrete Real unmet(unit="mm", start=0, fixed=true) "Demand not met in the last step";
  discrete Real drained(unit="mm", start=0, fixed=true) "Water lost below the profile in the last step";
  discrete Real total_in(unit="mm", start=0, fixed=true) "Water that entered since the start";
  discrete Real total_out(unit="mm", start=0, fixed=true) "Water taken or drained since the start";
  output Real budget_error(unit="mm") = total_in - total_out - (storage - storage_start)
    "In minus out minus change in storage; zero when water is conserved";
protected
  Real storage_start(unit="mm") "Water held at the start";
  Real entering(unit="mm") = (rain - runoff + irrigation + capillary_rise)*step_time/86400
    "Water entering in one step";
  Real wanted(unit="mm") = crop_coefficient*reference_et*step_time/86400 "Demand in one step";
  Real leaving(unit="mm") "Water leaving the bottom in one step";
  Real missing(unit="mm") "Demand left below the last layer in one step";
algorithm
  when sample(step_time, step_time) then
    taken := wanted - missing;
    unmet := missing;
    drained := leaving;
    total_in := pre(total_in) + entering;
    total_out := pre(total_out) + wanted - missing + leaving;
  end when;
end PartialSoil;
