within LunCo.Process;
function firstMin "Index of the smallest value, the first one on a tie. Use it to choose the next job by urgency"
  input Real x[:];
  output Real index;
protected
  Real best;
algorithm
  best := x[1];
  index := 1;
  for i in 2:size(x, 1) loop
    if x[i] < best then
      best := x[i];
      index := i;
    end if;
  end for;
end firstMin;
