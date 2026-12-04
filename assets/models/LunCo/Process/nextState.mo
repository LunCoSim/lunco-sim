within LunCo.Process;
function nextState "One step of a state machine: the first rule that leaves the current state and whose condition holds fires"
  input Integer state "Current state";
  input Real elapsed(unit="s") "Time in that state at the end of this step";
  input Integer leaves[:] "Rule k leaves state leaves[k]";
  input Integer enters[size(leaves, 1)] "for state enters[k]";
  input Boolean condition[size(leaves, 1)] "when condition[k] holds";
  output Integer new_state;
  output Real timer(unit="s") "Time in the new state";
  output Integer rule "Rule that fired, 0 for none";
algorithm
  new_state := state;
  timer := elapsed;
  rule := 0;
  for k in 1:size(leaves, 1) loop
    if rule == 0 and leaves[k] == state and condition[k] then
      new_state := enters[k];
      timer := 0;
      rule := k;
    end if;
  end for;
end nextState;
