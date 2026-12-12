//! Audit every parsed rule before fixture evaluation, including unreachable rules.
//! Keep the pinned Regorus AST dependency here so new variants require review.
use regorus::unstable::{Expr, Literal, Module, Query, Rule, RuleHead};

const MAX_DEPTH: usize = 64;

pub(super) fn accepts(module: &Module) -> bool {
    module.policy.iter().all(|rule| match rule.as_ref() {
        Rule::Default { refr, args, value, .. } => args.is_empty() && expression(refr, 0) && expression(value, 0),
        Rule::Spec { head, bodies, .. } => {
            let valid = match head {
                RuleHead::Compr { refr, assign, .. } => {
                    expression(refr, 0) && assign.as_ref().is_none_or(|a| expression(&a.value, 0))
                }
                RuleHead::Set { refr, key, .. } => expression(refr, 0) && key.as_ref().is_none_or(|k| expression(k, 0)),
                RuleHead::Func { .. } => false,
            };
            valid
                && bodies
                    .iter()
                    .all(|body| body.assign.as_ref().is_none_or(|a| expression(&a.value, 0)) && query(&body.query, 0))
        }
    })
}

fn query(body: &Query, depth: usize) -> bool {
    depth < MAX_DEPTH
        && body.stmts.iter().all(|stmt| {
            // A substitution can change the meaning of an otherwise approved call.
            stmt.with_mods.is_empty()
                && match &stmt.literal {
                    Literal::SomeVars { .. } => true,
                    Literal::SomeIn { key, value, collection, .. } => {
                        key.as_ref().is_none_or(|k| expression(k, depth + 1))
                            && expression(value, depth + 1)
                            && expression(collection, depth + 1)
                    }
                    Literal::Expr { expr, .. } | Literal::NotExpr { expr, .. } => expression(expr, depth + 1),
                    Literal::Every { domain, query: nested, .. } => {
                        expression(domain, depth + 1) && query(nested, depth + 1)
                    }
                }
        })
}

fn approved(name: &Expr) -> bool {
    let Expr::Var { value, .. } = name else { return false };
    value
        .as_string()
        .is_ok_and(|name| matches!(name.as_ref(), "count" | "min" | "is_array"))
}

fn expression(expr: &Expr, depth: usize) -> bool {
    if depth >= MAX_DEPTH {
        return false;
    }
    let check = |child: &Expr| expression(child, depth + 1);
    match expr {
        Expr::String { .. }
        | Expr::RawString { .. }
        | Expr::Number { .. }
        | Expr::Bool { .. }
        | Expr::Null { .. }
        | Expr::Var { .. } => true,
        Expr::Array { items, .. } | Expr::Set { items, .. } => items.iter().all(|item| check(item)),
        Expr::Object { fields, .. } => fields.iter().all(|(_, key, value)| check(key) && check(value)),
        Expr::ArrayCompr { term, query: body, .. } | Expr::SetCompr { term, query: body, .. } => {
            check(term) && query(body, depth + 1)
        }
        Expr::ObjectCompr { key, value, query: body, .. } => check(key) && check(value) && query(body, depth + 1),
        Expr::Call { fcn, params, .. } => approved(fcn) && params.iter().all(|arg| check(arg)),
        Expr::UnaryExpr { expr, .. } | Expr::RefDot { refr: expr, .. } => check(expr),
        Expr::RefBrack { refr, index, .. } => check(refr) && check(index),
        Expr::BinExpr { lhs, rhs, .. }
        | Expr::BoolExpr { lhs, rhs, .. }
        | Expr::ArithExpr { lhs, rhs, .. }
        | Expr::AssignExpr { lhs, rhs, .. } => check(lhs) && check(rhs),
        Expr::Membership { key, value, collection, .. } => {
            key.as_ref().is_none_or(|k| check(k)) && check(value) && check(collection)
        }
    }
}
