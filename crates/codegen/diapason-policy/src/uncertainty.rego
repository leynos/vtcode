package diapason.units.uncertainty

import rego.v1

result := {"schema_version": 1, "findings": [finding]} if {
    input.graph.opaque
    finding := {
        "rule_id": "opaque",
        "kind": "review",
        "node_ids": [1],
        "reason_code": "incomplete_analysis",
    }
}
