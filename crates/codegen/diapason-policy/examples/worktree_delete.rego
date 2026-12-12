package diapason.units.worktree_delete

import rego.v1

# Only a host assertion of boolean true establishes containment.
contained(node) if {
    node.all_targets_inside_assigned_worktree == true
}

findings contains {
    "rule_id": "recursive-delete-worktree",
    "kind": "deny",
    "node_ids": [node.id],
    "reason_code": "worktree_containment_unproven",
} if {
    some node in input.graph.nodes
    node.operation == "delete"
    node.recursive == true
    node.force == true
    not contained(node)
}

result := {"schema_version": 1, "findings": findings} if {
    input.graph.schema_version == 2
    is_array(input.graph.nodes)
}
