//! Checks in scripts (docs/requirements/agent.md AG-CK-01/02, ADR-0054):
//! `check("name", || { … })` with `expect`, `expect_near`, `expect_between`,
//! `expect_eq` (AG-SC-20) and `part("Name")`, the built shape of a project
//! part.
//!
//! Checks run in plain runs (`PartMode::All`); declaring and building one
//! part only record their names. A failed expectation is recorded and the
//! check goes on; a script error ends the check and is recorded with it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use rhai::{Dynamic, Engine, FnPtr, NativeCallContext};
use serde_json::{Value, json};

use super::api::{Rr, num, runtime};
use super::{
    DeclaredPart, PartMode, RunOptions, RunOutput, ScriptError, Shape, read_brep, script_error,
};

/// What checks and `part("Name")` work on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CheckOptions {
    /// BREP files of the built parts `part("Name")` returns; other names
    /// are parts this run built itself, or errors.
    pub built: BTreeMap<String, PathBuf>,
    /// How the built parts are declared: `print_report("Name")` takes the
    /// print pose and the visible faces from here (AG-SC-41). Parts this
    /// run declares itself need no entry.
    pub declared: Vec<DeclaredPart>,
    /// Run only the checks with these names; `None` = all.
    pub only: Option<Vec<String>>,
}

/// One recorded expectation (AG-CK-02).
#[derive(Debug, Clone, PartialEq)]
pub struct Expectation {
    pub text: String,
    pub passed: bool,
    /// The measured number, the condition of `expect`, or the value of
    /// `expect_eq` (int, float, string or bool).
    pub actual: Value,
    /// The wanted number or value, `[min, max]` of `expect_between`, or `true`.
    pub expected: Value,
    /// Tolerance of `expect_near`, otherwise null.
    pub tol: Value,
}

/// A check declared with `check(name, closure)`.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckResult {
    pub name: String,
    /// False if the closure did not run (declaring, or not selected).
    pub ran: bool,
    pub expectations: Vec<Expectation>,
    /// The script error that ended the check.
    pub error: Option<ScriptError>,
    /// Names asked from `part("Name")`, found or not, and the hosts whose
    /// print pose was taken for a guest.
    pub parts_read: Vec<String>,
}

impl CheckResult {
    /// The check ran without error and every expectation holds.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.ran && self.error.is_none() && self.expectations.iter().all(|e| e.passed)
    }
}

/// The built parts of a run: what `part("Name")` answers.
pub(super) struct Parts {
    output: Rc<RefCell<RunOutput>>,
    /// True while the closure of the last entry of `output.checks` runs.
    active: Rc<Cell<bool>>,
    files: BTreeMap<String, PathBuf>,
    declared: Vec<DeclaredPart>,
    loaded: RefCell<BTreeMap<String, Shape>>,
}

impl Parts {
    /// The built shape of the part `name`; a check that asks is recorded
    /// as having read it.
    pub(super) fn shape(&self, name: &str) -> Rr<Shape> {
        self.read(name);
        if let Some(shape) = self.loaded.borrow().get(name) {
            return Ok(shape.clone());
        }
        if let Some(file) = self.files.get(name) {
            let shape = read_brep(file).map_err(|e| runtime(format!("part {name:?}: {e}")))?;
            self.loaded.borrow_mut().insert(name.to_owned(), shape.clone());
            return Ok(shape);
        }
        let out = self.output.borrow();
        match out.shapes.iter().rev().find(|(n, _)| n == name) {
            Some((_, shape)) if out.parts.iter().any(|p| p.name == name) => Ok(shape.clone()),
            _ => Err(runtime(format!("part {name:?} is not built and current"))),
        }
    }

    /// Records that the running check depends on the part `name`: it
    /// becomes stale when that part changes (AG-CK-03).
    pub(super) fn read(&self, name: &str) {
        if self.active.get()
            && let Some(check) = self.output.borrow_mut().checks.last_mut()
        {
            check.parts_read.push(name.to_owned());
        }
    }

    /// How the part `name` is declared: by this run, else by the caller.
    pub(super) fn declared(&self, name: &str) -> Option<DeclaredPart> {
        let own = self.output.borrow().parts.iter().rev().find(|p| p.name == name).cloned();
        own.or_else(|| self.declared.iter().find(|p| p.name == name).cloned())
    }
}

pub(super) fn register(
    engine: &mut Engine,
    output: &Rc<RefCell<RunOutput>>,
    options: &RunOptions,
) -> Rc<Parts> {
    let active = Rc::new(Cell::new(false));
    let parts = Rc::new(Parts {
        output: Rc::clone(output),
        active: Rc::clone(&active),
        files: options.check.built.clone(),
        declared: options.check.declared.clone(),
        loaded: RefCell::default(),
    });
    let built = Rc::clone(&parts);
    engine.register_fn("part", move |name: &str| built.shape(name));
    register_check(engine, output, &active, options);
    register_expectations(engine, output, &active);
    parts
}

fn register_check(
    engine: &mut Engine,
    output: &Rc<RefCell<RunOutput>>,
    active: &Rc<Cell<bool>>,
    options: &RunOptions,
) {
    let (out, active) = (Rc::clone(output), Rc::clone(active));
    let run_all = options.parts == PartMode::All;
    let only = options.check.only.clone();
    engine.register_fn("check", move |ctx: NativeCallContext, name: &str, body: FnPtr| -> Rr<()> {
        if active.get() {
            return Err(runtime(format!("check {name:?}: checks cannot be nested")));
        }
        if out.borrow().checks.iter().any(|c| c.name == name) {
            return Err(runtime(format!("check {name:?} is declared twice")));
        }
        let ran = run_all && only.as_ref().is_none_or(|names| names.iter().any(|n| n == name));
        out.borrow_mut().checks.push(CheckResult {
            name: name.to_owned(),
            ran,
            expectations: Vec::new(),
            error: None,
            parts_read: Vec::new(),
        });
        if !ran {
            return Ok(());
        }
        active.set(true);
        let result: Rr<Dynamic> = body.call_within_context(&ctx, ());
        active.set(false);
        if let Err(e) = result
            && let Some(check) = out.borrow_mut().checks.last_mut()
        {
            check.error = Some(script_error(*e));
        }
        Ok(())
    });
}

fn register_expectations(
    engine: &mut Engine,
    output: &Rc<RefCell<RunOutput>>,
    active: &Rc<Cell<bool>>,
) {
    let (out, active) = (Rc::clone(output), Rc::clone(active));
    let record = Rc::new(move |function: &str, expectation: Expectation| -> Rr<()> {
        if !active.get() {
            return Err(runtime(format!("{function} is only available inside check(...)")));
        }
        if let Some(check) = out.borrow_mut().checks.last_mut() {
            check.expectations.push(expectation);
        }
        Ok(())
    });

    let rec = Rc::clone(&record);
    engine.register_fn("expect", move |cond: bool, text: &str| {
        let expectation = Expectation {
            text: text.to_owned(),
            passed: cond,
            actual: json!(cond),
            expected: json!(true),
            tol: Value::Null,
        };
        rec("expect", expectation)
    });

    let rec = Rc::clone(&record);
    engine.register_fn(
        "expect_near",
        move |actual: Dynamic, expected: Dynamic, tol: Dynamic, text: &str| {
            let actual = num(&actual, "expect_near: actual")?;
            let expected = num(&expected, "expect_near: expected")?;
            let tol = num(&tol, "expect_near: tol")?;
            let expectation = Expectation {
                text: text.to_owned(),
                // NaN compares false: it is never near.
                passed: (actual - expected).abs() <= tol,
                actual: json!(actual),
                expected: json!(expected),
                tol: json!(tol),
            };
            rec("expect_near", expectation)
        },
    );

    let rec = Rc::clone(&record);
    engine.register_fn("expect_eq", move |actual: Dynamic, expected: Dynamic, text: &str| {
        let actual = plain(&actual, "actual")?;
        let expected = plain(&expected, "expected")?;
        let passed = match (&actual, &expected) {
            // An int equals the float of the same value; floats compare exactly.
            (Value::Number(a), Value::Number(e)) if a.is_f64() || e.is_f64() => {
                a.as_f64() == e.as_f64()
            }
            // NaN and infinity have no JSON number and never pass.
            (Value::Null, _) | (_, Value::Null) => false,
            (a, e) => a == e,
        };
        let expectation =
            Expectation { text: text.to_owned(), passed, actual, expected, tol: Value::Null };
        rec("expect_eq", expectation)
    });

    engine.register_fn(
        "expect_between",
        move |actual: Dynamic, min: Dynamic, max: Dynamic, text: &str| {
            let actual = num(&actual, "expect_between: actual")?;
            let min = num(&min, "expect_between: min")?;
            let max = num(&max, "expect_between: max")?;
            let expectation = Expectation {
                text: text.to_owned(),
                passed: actual >= min && actual <= max,
                actual: json!(actual),
                expected: json!([min, max]),
                tol: Value::Null,
            };
            record("expect_between", expectation)
        },
    );
}

/// A value `expect_eq` compares and records.
fn plain(v: &Dynamic, what: &str) -> Rr<Value> {
    if let Ok(i) = v.as_int() {
        Ok(json!(i))
    } else if let Ok(f) = v.as_float() {
        Ok(json!(f))
    } else if let Ok(b) = v.as_bool() {
        Ok(json!(b))
    } else if let Ok(s) = v.clone().into_string() {
        Ok(json!(s))
    } else {
        Err(runtime(format!(
            "expect_eq: {what} must be an int, float, string or bool, got {}",
            v.type_name()
        )))
    }
}
