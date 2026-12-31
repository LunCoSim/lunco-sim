within LunCo.Effects;
function latticeMix "Mixes the whole numbers 0 to 288, each into another one"
  input Real x;
  output Real y;
protected
  Real product;
algorithm
  // No product exceeds 2^24 for x up to 600, so single precision holds each exactly.
  product := (34*x + 1)*x;
  y := product - 289*floor(product/289);
end latticeMix;
