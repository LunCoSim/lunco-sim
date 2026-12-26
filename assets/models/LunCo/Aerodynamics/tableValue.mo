within LunCo.Aerodynamics;
function tableValue "Value of a table at one point: straight lines between its rows, the end values outside"
  input Real x[:] "Where the rows are, rising";
  input Real y[:] "Value at each row";
  input Real at "Where the value is wanted";
  output Real value;
algorithm
  value := y[1];
  for row in 2:size(x, 1) loop
    if at >= x[row] then
      value := y[row];
    else
      if at >= x[row - 1] then
        value := y[row - 1] + (y[row] - y[row - 1])*(at - x[row - 1])/(x[row] - x[row - 1]);
      end if;
    end if;
  end for;
end tableValue;
