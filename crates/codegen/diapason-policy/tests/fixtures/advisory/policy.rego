package diapason.units.advisory

import rego.v1

result := {"schema_version": 1, "findings": [finding]} if {
    input.schema_version == 1
    finding := {
        "kind": data.private["data.json"].kind,
        "rule_id": "review",
        "node_ids": input.ids,
        "reason_code": "manual_review",
    }
}
