//! The first pass over a file: which names are bound to a sensitive module or global.

use std::collections::{HashMap, HashSet};

use oxc_ast::ast::{
    BindingIdentifier, BindingPatternKind, CallExpression, Expression, ImportDeclaration, ImportDeclarationSpecifier,
    VariableDeclarator,
};
use oxc_ast_visit::{Visit, walk};

use super::helpers::module_load;
use super::lists::SENSITIVE_MODULES;

/// What a name stands for that was bound by importing a sensitive module.
#[derive(Clone, Debug)]
pub(super) enum Binding {
    /// The module itself (`import cp from 'child_process'`, `const https = require('https')`).
    Namespace(String),
    /// One member of it (`import { spawn as run } from 'child_process'` binds `run` to `spawn`).
    Member(String, String),
}

impl Binding {
    pub(super) fn module(&self) -> &str {
        match self {
            Self::Namespace(module) | Self::Member(module, _) => module,
        }
    }
}

/// The names the file bound itself, found before the rules run (an import is hoisted, a function is called before
/// the line that declares what it uses).
///
/// `names` are objects the file built (`const x = {...}`, `[...]`, `new Map()`): they hold data and not a way to
/// reach the global object. `bindings` are the names bound by importing a sensitive module.
#[derive(Default)]
pub(super) struct Collector {
    pub(super) names: HashSet<String>,
    pub(super) bindings: HashMap<String, Binding>,
    /// Every name the file declares (variables, parameters, functions, classes, imports).
    pub(super) declared: HashSet<String>,
    /// Names bound to the module `process` (`import p from 'node:process'`, `const p = require('process')`).
    pub(super) process_aliases: HashSet<String>,
}

/// The module a `require('m')`, `await import('m')` or `process.getBuiltinModule('m')` is, when it is a literal.
fn module_of(init: &Expression<'_>) -> Option<String> {
    let call_module = |call: &CallExpression<'_>| -> Option<String> {
        let loads = match call.callee.get_inner_expression() {
            Expression::Identifier(id) => matches!(id.name.as_str(), "require" | "getBuiltinModule"),
            Expression::StaticMemberExpression(member) => member.property.name == "getBuiltinModule",
            _ => false,
        };
        if !loads {
            return None;
        }
        match call.arguments.first()?.as_expression()?.get_inner_expression() {
            Expression::StringLiteral(text) => Some(text.value.as_str().to_owned()),
            _ => None,
        }
    };
    let name = match init.get_inner_expression() {
        Expression::CallExpression(call) => call_module(call)?,
        Expression::AwaitExpression(wait) => match wait.argument.get_inner_expression() {
            Expression::ImportExpression(import) => match import.source.get_inner_expression() {
                Expression::StringLiteral(text) => text.value.as_str().to_owned(),
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    let name = name.strip_prefix("node:").unwrap_or(&name).to_owned();
    SENSITIVE_MODULES.contains(&name.as_str()).then_some(name)
}

impl<'a> Visit<'a> for Collector {
    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        self.declared.insert(it.name.as_str().to_owned());
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        let source = it.source.value.as_str();
        let module = source.strip_prefix("node:").unwrap_or(source);
        if module == "process" {
            for specifier in it.specifiers.iter().flatten() {
                match specifier {
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => {
                        self.process_aliases.insert(spec.local.name.as_str().to_owned());
                    }
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => {
                        self.process_aliases.insert(spec.local.name.as_str().to_owned());
                    }
                    ImportDeclarationSpecifier::ImportSpecifier(_) => {}
                }
            }
        }
        if SENSITIVE_MODULES.contains(&module) {
            for specifier in it.specifiers.iter().flatten() {
                match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(spec) => {
                        self.bindings.insert(
                            spec.local.name.as_str().to_owned(),
                            Binding::Member(module.to_owned(), spec.imported.name().as_str().to_owned()),
                        );
                    }
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => {
                        self.bindings
                            .insert(spec.local.name.as_str().to_owned(), Binding::Namespace(module.to_owned()));
                    }
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => {
                        self.bindings
                            .insert(spec.local.name.as_str().to_owned(), Binding::Namespace(module.to_owned()));
                    }
                }
            }
        }
        walk::walk_import_declaration(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let Some(init) = &it.init {
            if let BindingPatternKind::BindingIdentifier(name) = &it.id.kind
                && module_load(init).is_some_and(|(_, spec)| spec.strip_prefix("node:").unwrap_or(&spec) == "process")
            {
                self.process_aliases.insert(name.name.as_str().to_owned());
            }
            if let Some(module) = module_of(init) {
                match &it.id.kind {
                    BindingPatternKind::BindingIdentifier(name) => {
                        self.bindings.insert(name.name.as_str().to_owned(), Binding::Namespace(module));
                    }
                    BindingPatternKind::ObjectPattern(pattern) => {
                        for property in &pattern.properties {
                            let local = match &property.value.kind {
                                BindingPatternKind::BindingIdentifier(id) => Some(id.name.as_str().to_owned()),
                                BindingPatternKind::AssignmentPattern(assign) => match &assign.left.kind {
                                    BindingPatternKind::BindingIdentifier(id) => Some(id.name.as_str().to_owned()),
                                    _ => None,
                                },
                                _ => None,
                            };
                            if let (Some(local), Some(key)) = (local, property.key.static_name()) {
                                self.bindings.insert(local, Binding::Member(module.clone(), key.into_owned()));
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let BindingPatternKind::BindingIdentifier(name) = &it.id.kind {
                let local = match init.get_inner_expression() {
                    Expression::ObjectExpression(_) | Expression::ArrayExpression(_) => true,
                    Expression::NewExpression(new) => {
                        matches!(new.callee.get_inner_expression(), Expression::Identifier(id) if matches!(id.name.as_str(), "Map" | "Set" | "WeakMap" | "WeakSet" | "Array"))
                    }
                    Expression::CallExpression(call) => matches!(
                        call.callee.get_inner_expression(),
                        Expression::StaticMemberExpression(member)
                            if matches!(member.object.get_inner_expression(), Expression::Identifier(id) if matches!(id.name.as_str(), "Object" | "JSON" | "Array"))
                                && matches!(member.property.name.as_str(), "create" | "fromEntries" | "entries" | "keys" | "values" | "parse" | "from" | "assign")
                    ),
                    _ => false,
                };
                if local {
                    self.names.insert(name.name.as_str().to_owned());
                }
            }
        }
        walk::walk_variable_declarator(self, it);
    }
}
