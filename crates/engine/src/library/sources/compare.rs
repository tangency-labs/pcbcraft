//! Side-by-side facts of two loaded native candidates. Nothing is chosen, substituted or mapped:
//! package names are shown as authored and never establish compatibility.
use super::{Catalog, Key, Kind};
use crate::library::parts::{Category, Reference, Requirement, Value as Fact};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// The facts one candidate contributes; a missing specification is absent, never a default.
struct Candidate {
    key: Key,
    part: Reference,
    category: Option<Arc<Category>>,
    manufacturer: Option<(String, String)>,
    values: BTreeMap<String, Fact>,
    packages: Vec<Value>,
}

/// Read a generic part's fixed values and all its packages, or a manufacturer record's
/// specifications and its one package. Other item kinds are refused.
fn candidate(catalog: &Catalog, key: &Key) -> Result<Candidate, String> {
    let reference = Reference { library: key.library.clone(), id: key.id.clone(), revision: key.revision };
    let (part, manufacturer, values, package) = match key.kind {
        Kind::Part => (reference, None, None, None),
        Kind::ManufacturerPart => {
            let record = catalog.manufacturer_part(&reference)?;
            (
                record.part.clone(),
                Some((record.manufacturer.clone(), record.mpn.clone())),
                Some(record.specifications.clone()),
                Some(record.package.clone()),
            )
        }
        _ => return Err("Candidates must be parts or manufacturer parts.".into()),
    };
    let resolved = catalog.resolve_part(&part)?;
    let packages = resolved
        .definition
        .packages
        .iter()
        .filter(|(id, _)| package.as_ref().is_none_or(|chosen| chosen == *id))
        .map(|(id, package)| json!({"id":id,"name":package.name,"footprint":package.footprint}))
        .collect();
    Ok(Candidate {
        key: key.clone(),
        part,
        category: resolved.category.clone(),
        manufacturer,
        values: values.unwrap_or_else(|| resolved.definition.fixed_parameters.clone()),
        packages,
    })
}

/// Name a requirement finding for one value: an absent value is unknown and never passes; a
/// present value passes a presence-only requirement (`None`) and is judged by a typed one.
fn finding(requirement: Option<&Requirement>, value: Option<&Fact>) -> &'static str {
    match value {
        None => "unknown",
        Some(value) if requirement.is_none_or(|requirement| requirement.matches(value)) => "pass",
        Some(_) => "fail",
    }
}

/// Fold one candidate's findings: any fail fails, else any unknown is unknown, else it passes.
fn suitability<'a>(findings: impl Iterator<Item = &'a str>) -> &'a str {
    findings.fold("pass", |overall, finding| match (overall, finding) {
        ("fail", _) | (_, "fail") => "fail",
        ("unknown", _) | (_, "unknown") => "unknown",
        _ => "pass",
    })
}

/// Compare exactly two loaded candidates of one category field by field, in category order.
/// Values are canonical base-unit decimals, so equal quantities written with different
/// prefixes are equal here; `same` is null when either value is missing. Requirements use
/// the typed comparisons of [`Requirement::matches`] and must name fields of that category.
/// `present` names fields that must have a value; a field there without a typed requirement
/// keeps a null requirement, passes with any value and stays unknown when the value is missing.
/// The `library.compare_parts` read command and the Parts Catalog comparison both call this.
pub fn compare(catalog: &Catalog, keys: &[Key], requirements: &BTreeMap<String, Requirement>, present: &BTreeSet<String>) -> Result<Value, String> {
    let [first, second] = keys else { return Err("Compare exactly two candidates.".into()) };
    let candidates = [candidate(catalog, first)?, candidate(catalog, second)?];
    if candidates[0].category != candidates[1].category {
        return Err("Candidates must share one category.".into());
    }
    let Some(category) = candidates[0].category.as_deref() else { return Err("Candidates must belong to a category.".into()) };
    let fields = &category.fields;
    for (id, requirement) in requirements {
        let field = fields.get(id).ok_or_else(|| format!("Requirement field {id} is not in the candidates' category."))?;
        requirement.validate(field).map_err(|error| format!("{id}: {error}"))?;
    }
    if let Some(id) = present.iter().find(|id| !fields.contains_key(*id)) {
        return Err(format!("Present field {id} is not in the candidates' category."));
    }
    let rows: Vec<Value> = fields
        .iter()
        .map(|(id, field)| {
            let values = candidates.each_ref().map(|candidate| candidate.values.get(id));
            let same = match values {
                [Some(a), Some(b)] => json!(a == b),
                _ => Value::Null,
            };
            let requirement = requirements.get(id);
            let results = (requirement.is_some() || present.contains(id)).then(|| values.map(|value| finding(requirement, value)));
            json!({"field":id,"name":field.name,"values":values,"same":same,"requirement":requirement,"results":results})
        })
        .collect();
    let summaries: Vec<Value> = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let findings = rows.iter().filter_map(|row| row["results"][index].as_str());
            let suitability = (!requirements.is_empty() || !present.is_empty()).then(|| suitability(findings));
            let (manufacturer, mpn) = candidate.manufacturer.clone().unzip();
            json!({"candidate":candidate.key,"part":candidate.part,"manufacturer":manufacturer,"mpn":mpn,
                "packages":candidate.packages,"suitability":suitability})
        })
        .collect();
    Ok(json!({"category":category.reference(),"candidates":summaries,"fields":rows}))
}
