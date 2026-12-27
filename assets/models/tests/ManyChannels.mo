model ManyChannels "Thousands of changing values, for measuring the interface"
  Real value[3000] "Each grows at its own rate";
  output Real total "Their sum";
equation
  for i in 1:3000 loop
    value[i] = i * time;
  end for;
  total = sum(value);
end ManyChannels;
