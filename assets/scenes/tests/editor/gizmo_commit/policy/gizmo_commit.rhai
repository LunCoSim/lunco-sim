// This Twin keeps gizmo moves of its Kept prim in the document. Other moves
// stay live, and the Broken prim returns an invalid intent on purpose.
fn commit_intent(facts) {
    if facts.path.starts_with("/GizmoCommit/Kept") { return "Persistent"; }
    if facts.path.starts_with("/GizmoCommit/Broken") { return "Sometimes"; }
    "Interactive"
}
