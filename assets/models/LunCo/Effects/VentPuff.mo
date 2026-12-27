within LunCo.Effects;
model VentPuff "White cloud at a vent that lets cold gas out"
  extends LunCo.Effects.CloudGrowth(rise_s = 0.5, settle_s = 2.5);
  parameter Real full_flow_kgs(unit = "kg/s") = 5 "Flow that makes the full puff, by eye";
  input Real flow_kgs(unit = "kg/s") = 0 "Gas that leaves the vent";
equation
  assert(full_flow_kgs > 0, "VentPuff requires a positive full flow");
  target = sqrt(max(0, min(1, flow_kgs/full_flow_kgs)));
end VentPuff;
