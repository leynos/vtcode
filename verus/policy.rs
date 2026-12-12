//! Algebra for the host's finite catalogue of enforceable sandbox profiles.
use vstd::prelude::*;

verus! {

proof fn intersection_preserves_restrictions(available: u64, required: u64, extra: u64)
{
    assert(((available & required) & extra) & (available & required)
        == ((available & required) & extra)) by (bit_vector);
    assert(((available & required) & extra) & extra
        == ((available & required) & extra)) by (bit_vector);
    assert(((available & required) & extra)
        == ((available & extra) & required)) by (bit_vector);
    assert((available & required) == 0
        ==> ((available & required) & extra) == 0) by (bit_vector);
}

proof fn restriction_preserves_block(
    fault: bool, denied: bool, needs_review: bool, profiles: u64,
    new_denial: bool, new_review: bool, restriction: u64,
)
{
    let eligible = !fault && !denied && !needs_review && profiles != 0;
    let remaining = profiles & restriction;
    assert(profiles == 0 ==> (profiles & restriction) == 0) by (bit_vector);
    let after = !fault && !(denied || new_denial)
        && !(needs_review || new_review) && remaining != 0;
    assert(after ==> eligible);
}

fn main() {}
}
