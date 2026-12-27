# Test participant of `scenes/tests/python_cosim_chain.usda`: the Python adapter
# reads `signal` from a Modelica oscillator and writes `scaled`, which drives a
# rigid body. The gain matches `models/Amplifier.mo`, so both chains share one
# verdict.
#
# `inputs` and `outputs` are dicts filled by `lunco-scripting::run_scripted_models`.
gain = 50.0
outputs["scaled"] = inputs.get("signal", 0.0) * gain
