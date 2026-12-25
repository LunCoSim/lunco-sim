//! Port names as people read them, and the card width they need.
use super::projection::UsdPrimNodeData;
use lunco_canvas::{Node, Port};

/// Conservative two-column caption geometry in canvas rendering points.
pub(super) fn card_width(longest_caption: usize) -> f32 {
    // String lengths are bounded by usize, whose range fits finite f32.
    (36.0 + longest_caption as f32 * 16.0).max(250.0)
}

pub(super) fn endpoint(identity: &str, member: Option<&str>) -> String {
    let name = identity.split_once(':').map_or(identity, |(_, name)| name);
    let caption = if name.starts_with('~') {
        "body".into()
    } else {
        name.replace('_', " ")
    };
    member.map_or(caption.clone(), |member| format!("{member} · {caption}"))
}

pub(super) fn port(node: &Node, port: &Port) -> String {
    let data = node.data.downcast_ref::<UsdPrimNodeData>();
    let member = data.and_then(|data| data.group_ports.get(port.id.as_str()));
    let identity = member.map_or(port.id.as_str(), |member| member.port.as_str());
    if let (Some(data), Some(member)) = (data, member) {
        let repeated = data
            .group_ports
            .values()
            .filter(|other| other.port == member.port)
            .count()
            > 1;
        if repeated || identity.starts_with('~') {
            return endpoint(identity, Some(&member.node.label));
        }
    }
    endpoint(identity, None)
}
