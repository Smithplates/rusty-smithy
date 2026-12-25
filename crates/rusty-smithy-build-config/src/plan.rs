use std::collections::BTreeSet;

use serde_json::Value;

use crate::{BuildConfig, TransformConfig};

enum Step<'a> {
    Enter(&'a str),
    Run(&'a TransformConfig),
    Leave(&'a str),
}

type Execute<'a> = dyn FnMut(&str, &TransformConfig) -> Result<Vec<String>, String> + 'a;

impl BuildConfig {
    pub(super) fn validate_graph(&self) -> Result<(), String> {
        let mut checked = BTreeSet::new();
        for name in self.projections.keys() {
            self.walk(name, &mut checked, None)?;
        }
        Ok(())
    }

    /// Expand `apply` in place, preserving repeated applications and argument order.
    ///
    /// # Errors
    /// Returns an error for invalid arguments, missing targets or cycles.
    pub fn transforms(&self, projection: &str) -> Result<Vec<TransformConfig>, String> {
        let mut result = Vec::new();
        self.visit_transforms(projection, |_, t| {
            result.push(t.clone());
            Ok(Vec::new())
        })?;
        Ok(result)
    }

    /// Execute transforms in order. The visitor can queue additional projections
    /// immediately after a transform, using the same cycle checks as `apply`.
    ///
    /// # Errors
    /// Returns visitor errors, bad projection references, cycles or excessive expansion.
    pub fn visit_transforms(
        &self,
        projection: &str,
        mut execute: impl FnMut(&str, &TransformConfig) -> Result<Vec<String>, String>,
    ) -> Result<(), String> {
        self.walk(projection, &mut BTreeSet::new(), Some(&mut execute))
    }

    // Use an explicit stack so projection depth does not consume the call stack.
    fn walk<'a>(
        &'a self,
        root: &'a str,
        checked: &mut BTreeSet<&'a str>,
        mut output: Option<&mut Execute<'_>>,
    ) -> Result<(), String> {
        let mut pending = vec![Step::Enter(root)];
        let mut active = BTreeSet::new();
        let mut chain = Vec::new();
        let mut remaining = 100_000usize;
        while let Some(step) = pending.pop() {
            remaining = remaining
                .checked_sub(1)
                .ok_or("projection expansion exceeds 100000 steps")?;
            match step {
                Step::Enter(name) => {
                    if checked.contains(name) {
                        continue;
                    }
                    if !active.insert(name) {
                        if chain.last() == Some(&name) {
                            return Err(format!(
                                "Cannot recursively apply the same projection: {name}"
                            ));
                        }
                        chain.push(name);
                        return Err(format!(
                            "Cycle found in apply transforms: {}",
                            chain.join(" -> ")
                        ));
                    }
                    let projection = self.projection(name)?;
                    chain.push(name);
                    pending.push(Step::Leave(name));
                    pending.extend(projection.transforms.iter().rev().map(Step::Run));
                }
                Step::Run(transform) if transform.name == "apply" => {
                    let targets = transform
                        .args
                        .get("__args")
                        .or_else(|| transform.args.get("projections"))
                        .and_then(Value::as_array)
                        .ok_or("apply requires a projections array")?;
                    for target in targets.iter().rev() {
                        pending.push(Step::Enter(
                            target
                                .as_str()
                                .ok_or("apply projection names must be strings")?,
                        ));
                    }
                }
                Step::Run(transform) => {
                    if let Some(execute) = &mut output {
                        let projection = chain.last().ok_or("missing projection")?;
                        for target in execute(projection, transform)?.into_iter().rev() {
                            let (name, _) = self
                                .projections
                                .get_key_value(&target)
                                .ok_or_else(|| format!("unknown queued projection `{target}`"))?;
                            pending.push(Step::Enter(name));
                        }
                    }
                }
                Step::Leave(name) => {
                    let _ = active.remove(name);
                    let _ = chain.pop();
                    if output.is_none() {
                        let _ = checked.insert(name);
                    }
                }
            }
        }
        Ok(())
    }
}
