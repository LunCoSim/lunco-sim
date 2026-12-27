// Production USD/Rhai acceptance for Modelica -> Modelica -> Avian propagation.
//
// USD authors the participants and native connections. This scenario observes
// only the public runtime surfaces, so the same contract covers the scene
// loader, source dispatch, cross-entity wiring and the Avian sink. A body
// without a wire is the control.
import "lunco://scripting/tests/lib/cosim_chain.rhai" as chain;

const ROOT = "/CosimChain";

fn simulation_dependencies(me, ctx) {
    #{
        modelica_entities: [find_path(ROOT + "/Oscillator"), find_path(ROOT + "/Amplifier")],
        entity_reads: [find_path(ROOT + "/CosimTarget"), find_path(ROOT + "/ControlBody")],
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
        fail_fast("a cosim-chain participant did not compose", "COSIM CHAIN", "COSIM_CHAIN");
        return;
    }
    this.chain = chain::observe(this.chain, dt());
    if !chain::finished(this.chain) { return; }
    this.done = true;
    report_verdict(chain::failures(this.chain), "COSIM CHAIN", "COSIM_CHAIN");
}
