package diapason.units.uncertainty

import rego.v1

result := {"schema_version": 1, "findings": [finding]} if {
    input.graph.schema_version == 2
    finding := {
        "rule_id": "opaque",
        "kind": "review",
        "node_ids": input.opaque_ids,
        "reason_code": "incomplete_analysis",
    }
}
