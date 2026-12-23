// Diagram dependency admission through the simulation-owned command. A
// split window sends AdmitModelicaSourceRoots to the World that owns the
// source-root registry; the owner admits a registered root and refuses an
// unknown one with a terminal command error naming it.
// Run with scripts/api/run_rhai_test.sh against a production luncosim session.

let fails = [];
let created = cmd("CreateScratchModelicaDocument",
    #{ source: "model AdmitProbe\nend AdmitProbe;\n", name: "AdmitProbe" });
fails.push(t_true(created.ok == true && created.data != (), "the probe document is created"));
if created.ok == true {
    let doc = created.data.doc_id;
    let known = cmd("AdmitModelicaSourceRoots", #{ doc: doc, generation: 1, roots: ["LunCo"] });
    fails.push(t_true(known.ok == true,
        "a registered source root is admitted: " + known.to_string()));
    let unknown = cmd("AdmitModelicaSourceRoots",
        #{ doc: doc, generation: 1, roots: ["NoSuchLib"] });
    fails.push(t_true(unknown.ok != true && unknown.error != ()
        && unknown.error.contains("NoSuchLib"),
        "an unknown source root is refused by name: " + unknown.to_string()));
    let closed = cmd("CloseScratchModelicaDocument", #{ doc_id: doc });
    fails.push(t_true(closed.ok == true, "the probe document closes"));
}
t_report(fails);
