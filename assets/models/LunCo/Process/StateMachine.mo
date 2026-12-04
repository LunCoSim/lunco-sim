within LunCo.Process;
partial model StateMachine "Common face of everything that works in steps: its state, the time in it and the rule that fired"
  // A unit that extends this names its states in its own enumeration State, lists
  // its rules in two protected constant tables and calls, in its sampled when:
  //
  //   (state, timer, rule) := LunCo.Process.nextState(pre(state), pre(timer) + advance,
  //                                                   leaves, enters, {condition1, ...});
  //
  // Side effects follow the rule number (for example batches + 1 when "empty" fires).
  // Users of the unit read its Real 0/1 outputs, never its state numbers, so the unit
  // can change its states without breaking them.
  parameter Real step_time(unit="s", min=1e-3) = 60 "Decision step";
  discrete Integer state(start=1, fixed=true) "Current state, numbered as the enumeration State";
  discrete Real timer(unit="s", start=0, fixed=true) "Time in the current state";
  discrete Integer rule(start=0, fixed=true) "Rule that fired in the last step, 0 for none";
  output Real step = state - 1 "State number for scripts and cards, 0 is the first state";
  input Real up = 1 "1 while it can work: powered, in working order and crewed. 0 otherwise";
protected
  Boolean able = up > 0.5 "Can work in this step";
  Real advance(unit="s") = if able then step_time else 0 "Work time a step adds; none while it cannot work";
end StateMachine;
