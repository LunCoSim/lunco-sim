// Production USD/Rhai acceptance for the Python program adapter: the chain of
// `cosim_chain` with a Python amplifier, Modelica -> Python -> Avian.
import "lunco://scripting/tests/lib/cosim_chain.rhai" as chain;

const TEST_REQUIRES = "python";
const ROOT = "/PythonCosimChain";

fn simulation_dependencies(me, ctx) {
    #{
        modelica_entities: [find_path(ROOT + "/Oscillator")],
        entity_reads: [find_path(ROOT + "/Amplifier"), find_path(ROOT + "/CosimTarget"),
            find_path(ROOT + "/ControlBody")],
        entity_writes: [], query_reads: [], required_inputs: [],
    }
}

fn on_start(me, ctx) {
    this.done = false;
    this.chain = chain::start(ROOT);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if !chain::composed(this.chain) {
        this.done = true;
        fail_fast("a cosim-chain participant did not compose", "PYTHON COSIM CHAIN", "PYTHON_COSIM_CHAIN");
        return;
    }
    this.chain = chain::observe(this.chain, dt());
    if !chain::finished(this.chain) { return; }
    this.done = true;
    report_verdict(chain::failures(this.chain), "PYTHON COSIM CHAIN", "PYTHON_COSIM_CHAIN");
}
