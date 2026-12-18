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

/// Compare exactly two loaded candidates field by field: the first candidate's category fields
/// in category order, then the second's fields the first does not define. Each row says which
/// candidates' categories define the field (`defined`); a candidate whose category lacks it has
/// no value there. Values are canonical base-unit decimals, so equal quantities written with
/// different prefixes are equal here; `same` is null when either value is missing. A loaded
/// catalog never gives one field identity two meanings, so shared fields compare. Requirements use
/// the typed comparisons of [`Requirement::matches`] and must name a field one of the categories
/// defines, valid for every category that defines it. `present` names fields that must have a
/// value; a field there without a typed requirement keeps a null requirement, passes with any
/// value and stays unknown when the value is missing. `category` is the shared category, or null
/// when the candidates belong to different ones; `categories` names each candidate's.
/// The `library.compare_parts` read command and the catalog comparisons both call this.
pub fn compare(catalog: &Catalog, keys: &[Key], requirements: &BTreeMap<String, Requirement>, present: &BTreeSet<String>) -> Result<Value, String> {
    let [first, second] = keys else { return Err("Compare exactly two candidates.".into()) };
    let candidates = [candidate(catalog, first)?, candidate(catalog, second)?];
    let [Some(a), Some(b)] = candidates.each_ref().map(|candidate| candidate.category.as_deref()) else {
        return Err("Candidates must belong to a category.".into());
    };
    let defined = |id: &str| [a, b].map(|category| category.fields.get(id));
    let unknown = |id: &str| defined(id).iter().all(Option::is_none);
    for (id, requirement) in requirements {
        if unknown(id) {
            return Err(format!("Requirement field {id} is not in the candidates' category."));
        }
        for field in defined(id).into_iter().flatten() {
            requirement.validate(field).map_err(|error| format!("{id}: {error}"))?;
        }
    }
    if let Some(id) = present.iter().find(|id| unknown(id)) {
        return Err(format!("Present field {id} is not in the candidates' category."));
    }
    let rows: Vec<Value> = a
        .fields
        .keys()
        .chain(b.fields.keys().filter(|id| !a.fields.contains_key(*id)))
        .map(|id| {
            let fields = defined(id);
            let values = [0, 1].map(|index| fields[index].and(candidates[index].values.get(id)));
            let same = match values {
                [Some(first), Some(second)] => json!(first == second),
                _ => Value::Null,
            };
            let name = fields.into_iter().flatten().next().map_or("", |field| field.name.as_str());
            let requirement = requirements.get(id);
            let results = (requirement.is_some() || present.contains(id)).then(|| values.map(|value| finding(requirement, value)));
            json!({"field":id,"name":name,"defined":fields.map(|field| field.is_some()),"values":values,"same":same,
                "requirement":requirement,"results":results})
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
    let category = (a == b).then(|| a.reference());
    Ok(json!({"category":category,"categories":[a.reference(), b.reference()],"candidates":summaries,"fields":rows}))
}
