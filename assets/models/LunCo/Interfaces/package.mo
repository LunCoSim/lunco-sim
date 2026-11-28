within LunCo;
package Interfaces "Explicit boundaries between authored port contracts"
  annotation(
    Documentation(info="<html>
<p>Models that make a contract change visible in USD instead of hiding it in
a connection. <code>PrecisionBoundary</code> passes scalar values between
ports declared <code>double</code> and ports declared <code>float</code>; its
USD wrappers declare which side is which, and the model validates that every
value fits the single-precision range.</p>
</html>")
  );
end Interfaces;
