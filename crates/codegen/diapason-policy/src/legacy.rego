package diapason.legacy

import rego.v1

# The importer preserves order within each inventory list and the token policy.
# Select within a family only. No result is a grant.
matches := [i | some i; input.rules[i].matched]
denials := [i | some i; input.rules[i].matched; input.rules[i].id.decision == "forbidden"]
allows := [i | some i; input.rules[i].id.decision == "allow"]

result := {"selected": -1, "decision": "forbidden"} if {
    input.blank
} else := {"selected": i, "decision": "forbidden"} if {
    input.deny_first
    count(denials) > 0
    i := min(denials)
} else := {"selected": i, "decision": input.rules[i].id.decision} if {
    count(matches) > 0
    i := min(matches)
} else := {"selected": -1, "decision": "prompt"} if {
    not input.deny_first
} else := {"selected": -1, "decision": "allow"} if {
    count(allows) == 0
} else := {"selected": -1, "decision": "forbidden"}
