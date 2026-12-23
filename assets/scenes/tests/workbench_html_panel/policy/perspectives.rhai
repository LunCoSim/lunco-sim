fn install(policies) {
    let order = [];
    for policy in policies {
        order.push(install_manifest_policy(policy.hook, policy.entry, policy.source,
            policy.policy_file, policy.deterministic, policy.required));
    }
    order
}
// An HTML panel is placed by id, in one slot with a compiled egui panel.
fn assemble(facts) {
    let field = #{
        id: "field", title: "Field", interaction: "editor", scene_visible: true,
        description: "Read the field notes beside the live scene and its entities.",
        center: ["workbench::viewport"], right: ["field-notes", "entity_list"],
    };
    [field]
}
