//! The second pass: the rules read every node of the tree.

use oxc_ast::AstKind;
use oxc_ast::ast::{
    Argument, BinaryOperator, BindingIdentifier, BindingPatternKind, CallExpression, ComputedMemberExpression,
    ExportAllDeclaration, ExportNamedDeclaration, Expression, ForInStatement, IdentifierReference, ImportDeclaration,
    ImportDeclarationSpecifier, ImportExpression, NewExpression, SpreadElement, StaticMemberExpression, StringLiteral,
    TSTypeName, TemplateLiteral, UnaryExpression, UnaryOperator, VariableDeclarator, WithStatement,
};
use oxc_ast_visit::{Visit, walk};

use crate::finding::Class;
use crate::fold::{fold, fold_template};

use super::collect::Binding;
use super::helpers::{
    Source, call_load, destination_known, destructured_source, is_judged_name, is_number, literal_path, member_callee,
    module_load, new_name, shorten, unsafe_builtin, unsafe_load,
};
use super::lists::{EXEC_MODULES, GLOBALS, HIDDEN_EXEC_STRINGS};
use super::{NetEvent, Rules};

impl<'a> Visit<'a> for Rules {
    fn leave_node(&mut self, kind: AstKind<'a>) {
        if matches!(kind, AstKind::Function(_)) {
            self.function_depth = self.function_depth.saturating_sub(1);
        }
    }

    fn enter_node(&mut self, kind: AstKind<'a>) {
        if matches!(kind, AstKind::Function(_)) {
            self.function_depth += 1;
        }
        self.visited += 1;
        if self.visited & 1023 == 0 && !self.stopped && !self.budget.charge(1024) {
            self.stopped = true;
        }
    }

    fn visit_expression(&mut self, it: &Expression<'a>) {
        if !self.stopped {
            walk::walk_expression(self, it);
        }
    }

    fn visit_statement(&mut self, it: &oxc_ast::ast::Statement<'a>) {
        if !self.stopped {
            walk::walk_statement(self, it);
        }
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let line = self.line(it.span.start);
        let name = it.name.as_str();
        let direct = self.direct_idents.contains(&it.span.start);
        if !direct && let Some(binding) = self.bindings.get(name) {
            let loads_code = EXEC_MODULES.contains(&binding.module());
            self.indirect_use(&format!("`{name}`"), line, loads_code);
        }
        self.ident_value(name, line, direct);
        self.global_name(name, false, line);
    }

    fn visit_ts_type_name(&mut self, _it: &TSTypeName<'a>) {
        // A type names nothing that runs.
    }

    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        let name = it.name.as_str();
        if name.starts_with("_0x") && name.len() >= 6 && name.bytes().skip(3).all(|byte| byte.is_ascii_hexdigit()) {
            self.hex_idents += 1;
        }
        match name {
            "secrets" => self.out.uses_secrets = true,
            "fileOut" => self.out.uses_files = true,
            _ => {}
        }
        // A name the scan judges (`module`, `require`, `process`, every safe global) declared again, anywhere in the
        // file: parameter, `let` of another block, `catch`, class, function. Which scope it covers is not worked out, so
        // the use of the name is judged all the same (the set of declared names never frees a use) and the
        // declaration itself is `review`. An import of the name is the one thing that cannot be the object of the
        // runtime, and is left.
        if !self.in_import && is_judged_name(name) {
            let line = self.line(it.span.start);
            self.push(
                "code.shadow",
                Class::Review,
                Some(line),
                format!(
                    "declares `{name}` again, a name the scan judges, so a use of it cannot be told from the real one"
                ),
            );
        }
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        let line = self.line(it.span.start);
        self.on_string(it.value.as_str(), line);
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        let line = self.line(it.span.start);
        for quasi in &it.quasis {
            if let Some(cooked) = &quasi.value.cooked {
                self.on_string(cooked.as_str(), line);
            }
        }
        if !it.expressions.is_empty()
            && let Some(whole) = fold_template(it)
        {
            self.on_string(&whole, line);
        }
        walk::walk_template_literal(self, it);
    }

    fn visit_binary_expression(&mut self, it: &oxc_ast::ast::BinaryExpression<'a>) {
        if it.operator != BinaryOperator::Addition {
            walk::walk_binary_expression(self, it);
            return;
        }
        // A chain `a + b + c + ...` is read iteratively: it can be a million terms long.
        let mut operands: Vec<&Expression<'a>> = vec![&it.right];
        let mut left = &it.left;
        while let Expression::BinaryExpression(inner) = left.without_parentheses() {
            if inner.operator != BinaryOperator::Addition {
                break;
            }
            operands.push(&inner.right);
            left = &inner.left;
        }
        operands.push(left);
        operands.reverse();
        let line = self.line(it.span.start);
        let mut merged = String::new();
        let mut parts = 0;
        for operand in &operands {
            match fold(operand) {
                Some(text) if merged.len() + text.len() <= 64 * 1024 => {
                    merged.push_str(&text);
                    parts += 1;
                }
                _ => {
                    if parts >= 2 {
                        self.on_string(&merged, line);
                    }
                    merged.clear();
                    parts = 0;
                }
            }
        }
        if parts >= 2 {
            self.on_string(&merged, line);
        }
        for operand in operands {
            self.visit_expression(operand);
        }
    }

    fn visit_unary_expression(&mut self, it: &UnaryExpression<'a>) {
        if it.operator == UnaryOperator::Typeof
            && matches!(it.argument.without_parentheses(), Expression::Identifier(_))
        {
            return;
        }
        walk::walk_unary_expression(self, it);
    }

    fn visit_spread_element(&mut self, it: &SpreadElement<'a>) {
        self.env_enumerating += 1;
        walk::walk_spread_element(self, it);
        self.env_enumerating -= 1;
    }

    fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
        self.env_enumerating += 1;
        walk::walk_for_in_statement(self, it);
        self.env_enumerating -= 1;
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        let line = self.line(it.span.start);
        if let Some(init) = &it.init
            && let Some(start) = unsafe_load(init)
            && matches!(it.id.kind, BindingPatternKind::BindingIdentifier(_) | BindingPatternKind::ObjectPattern(_))
        {
            // `const cp = require('child_process')`: bound to a name, and what is done with the name is judged.
            self.judged_loads.insert(start);
        }
        if let (BindingPatternKind::ObjectPattern(pattern), Some(init)) = (&it.id.kind, &it.init)
            && module_load(init).is_some_and(|(_, spec)| spec.strip_prefix("node:").unwrap_or(&spec) == "process")
        {
            // `const { dlopen } = require('node:process')` is `process.dlopen`.
            for property in &pattern.properties {
                if let Some(name) = property.key.static_name() {
                    self.named_member("process", &name, line, 0, false);
                }
            }
            if pattern.rest.is_some() {
                self.indirect("an object rest of `process`", line);
            }
        }
        if let (BindingPatternKind::ObjectPattern(pattern), Some(init)) = (&it.id.kind, &it.init) {
            let source = destructured_source(init);
            if let Some(source) = source {
                for property in &pattern.properties {
                    let Some(name) = property.key.static_name() else { continue };
                    match source {
                        Source::Env => {
                            self.out.observed.insert("env.read");
                            self.add_env(name.into_owned());
                        }
                        Source::Process => self.named_member("process", &name, line, 0, false),
                        Source::Global => {
                            self.ident_value(&name, line, false);
                            self.global_name(&name, true, line);
                        }
                    }
                }
                if pattern.rest.is_some() {
                    let rest_line = line;
                    match source {
                        Source::Env => {
                            self.env_enumerating += 1;
                            self.env(None, rest_line);
                            self.env_enumerating -= 1;
                        }
                        _ => self.indirect("an object rest of the global object", rest_line),
                    }
                }
                self.visit_binding_pattern(&it.id);
                return;
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        let line = self.line(it.span.start);
        let property = it.property.name.as_str();
        match it.object.get_inner_expression() {
            Expression::Identifier(object) => {
                let name = object.name.as_str();
                self.global_name(name, false, line);
                // `cp.spawn(x)` is judged. `cp.spawn.call(x)`, `spawn.call(x)`, `fetch.bind(null)` and a member that is
                // only read are not.
                let calls_function = matches!(property, "call" | "apply" | "bind");
                let direct = self.direct_members.contains(&(it.span.start, it.span.end))
                    && !calls_function
                    && !matches!(self.bindings.get(name), Some(Binding::Member(..)));
                if !direct {
                    self.member_of_sensitive(name, &format!("`{name}.{property}`"), line);
                    if matches!(name, "eval" | "Function") {
                        self.ident_value(name, line, false);
                    }
                }
                self.named_member(name, property, line, it.span.start, direct);
            }
            Expression::StaticMemberExpression(inner)
                if inner.object.is_specific_id("process") && inner.property.name == "env" =>
            {
                self.env(Some(property), line);
            }
            Expression::StaticMemberExpression(inner) if property == "name" && inner.property.name == "constructor" => {
                // `value.constructor.name` reads the name of a class, it does not use the constructor.
                self.visit_expression(&inner.object);
            }
            other => {
                if property == "constructor"
                    && matches!(other, Expression::StaticMemberExpression(inner) if matches!(inner.property.name.as_str(), "constructor" | "prototype"))
                {
                    self.eval_like("`constructor.constructor` reaches `Function`, and it", line, false);
                    self.push(
                        "code.dynamic_require",
                        Class::Block,
                        Some(line),
                        "reaches `Function` through `constructor.constructor`".to_owned(),
                    );
                }
                self.property(property, line);
                self.visit_expression(other);
            }
        }
    }

    fn visit_computed_member_expression(&mut self, it: &ComputedMemberExpression<'a>) {
        let line = self.line(it.span.start);
        let key = fold(&it.expression);
        if let Some(name) = &key
            && !matches!(it.expression.get_inner_expression(), Expression::StringLiteral(_))
            && HIDDEN_EXEC_STRINGS.contains(&name.as_str())
        {
            self.out.observed.insert("dynamic.require");
            self.push(
                "code.dynamic_require",
                Class::Block,
                Some(line),
                format!("builds the name `{name}` from pieces to reach it"),
            );
        }
        match it.object.get_inner_expression() {
            Expression::Identifier(object) => {
                let name = object.name.as_str();
                self.global_name(name, false, line);
                // The same judgement as for `name.key`: `cp['spawn'](x)` is `cp.spawn(x)`, `cp['spawn']['call']` is not.
                let calls_function = key.as_deref().is_some_and(|key| matches!(key, "call" | "apply" | "bind"));
                let direct = self.direct_members.contains(&(it.span.start, it.span.end))
                    && !calls_function
                    && !matches!(self.bindings.get(name), Some(Binding::Member(..)));
                if !direct {
                    self.member_of_sensitive(name, &format!("`{name}[...]`"), line);
                }
                match &key {
                    Some(key) => self.named_member(name, key, line, it.span.start, direct),
                    None if GLOBALS.contains(&name) || matches!(name, "process" | "module" | "require") => {
                        self.indirect(&format!("`{name}[...]` with a computed name"), line);
                    }
                    None => {
                        if !self.locals.contains(name) && !is_number(&it.expression) {
                            self.dynamic_member(line);
                        }
                        self.visit_identifier_reference(object);
                    }
                }
            }
            Expression::StaticMemberExpression(inner)
                if inner.object.is_specific_id("process") && inner.property.name == "env" =>
            {
                match &key {
                    Some(key) => self.env(Some(key), line),
                    None => {
                        self.out.observed.insert("env.read");
                    }
                }
            }
            other => {
                match &key {
                    Some(key) => self.property(key, line),
                    None => {
                        if !is_number(&it.expression) && !self.proven_local(other) {
                            self.dynamic_member(line);
                        }
                    }
                }
                self.visit_expression(other);
            }
        }
        self.visit_expression(&it.expression);
    }

    fn visit_with_statement(&mut self, it: &WithStatement<'a>) {
        let line = self.line(it.span.start);
        self.reflection("a `with` statement", line);
        walk::walk_with_statement(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let line = self.line(it.span.start);
        if let Some((start, spec)) = call_load(it) {
            self.judge_load(start, &spec, line);
        }
        if let Some((object, name)) = member_callee(&it.callee)
            && let Some(start) = unsafe_load(object)
            && !matches!(name.as_str(), "then" | "catch" | "finally" | "call" | "apply" | "bind")
        {
            // `require('child_process').spawn(x)`: the call is judged by its name.
            self.judged_loads.insert(start);
        }
        self.mark_direct(&it.callee, it.optional);
        self.net_call(&it.callee, &it.arguments, line);
        self.address_arguments(&it.callee, &it.arguments, line);
        match it.callee.get_inner_expression() {
            Expression::StaticMemberExpression(member) if member.property.name == "getBuiltinModule" => {
                self.on_require(&it.arguments, line);
                if !member.object.is_specific_id("process") {
                    self.visit_expression(&member.object);
                }
                self.visit_arguments(&it.arguments);
                return;
            }
            Expression::Identifier(callee) if callee.name == "getBuiltinModule" => {
                self.on_require(&it.arguments, line);
                self.visit_arguments(&it.arguments);
                return;
            }
            Expression::Identifier(callee) => match callee.name.as_str() {
                "eval" => {
                    self.eval_call("`eval`", &it.arguments, line);
                    self.visit_arguments(&it.arguments);
                    return;
                }
                "Function" => {
                    self.eval_call("`Function`", &it.arguments, line);
                    self.visit_arguments(&it.arguments);
                    return;
                }
                "require" => {
                    self.on_require(&it.arguments, line);
                    self.visit_arguments(&it.arguments);
                    return;
                }
                name => {
                    // Under the name it was imported by: `import { spawn as run }` and `run(x)` is `spawn(x)`.
                    let effective = match self.bindings.get(name) {
                        Some(Binding::Member(_, member)) => member.clone(),
                        _ => name.to_owned(),
                    };
                    self.homedir(&effective, line);
                    self.record_call(&effective, &it.arguments, line);
                }
            },
            _ => {
                // `cp.spawn(x)` and `cp['spawn'](x)` are the same call: one function says which member it is.
                if let Some((object, method)) = member_callee(&it.callee) {
                    let method = method.as_str();
                    self.homedir(method, line);
                    if method == "constructor" {
                        self.eval_call("`.constructor(...)`", &it.arguments, line);
                    }
                    self.record_call(method, &it.arguments, line);
                    let enumerating = matches!(
                        (object.get_inner_expression(), method),
                        (Expression::Identifier(object), "keys" | "values" | "entries" | "assign" | "fromEntries" | "getOwnPropertyNames")
                            if object.name == "Object"
                    ) || matches!(
                        (object.get_inner_expression(), method),
                        (Expression::Identifier(object), "stringify") if object.name == "JSON"
                    ) || method == "structuredClone";
                    if enumerating {
                        self.env_enumerating += 1;
                        walk::walk_call_expression(self, it);
                        self.env_enumerating -= 1;
                        return;
                    }
                }
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        let line = self.line(it.span.start);
        // `new net.Socket()` makes an object that is used afterwards (`.connect(host)`), where the scan does not
        // look: a class of a sensitive module is not judged as a callee, so it is `review` as any other use is.
        if !self.is_bound(&it.callee) || self.data_class(&it.callee) {
            self.mark_direct(&it.callee, false);
        }
        if let Some(name) = new_name(&it.callee)
            && matches!(name.as_str(), "Server" | "WebSocketServer")
        {
            self.server_events.push(line);
        }
        if matches!(it.callee.get_inner_expression(), Expression::Identifier(id) if id.name == "XMLHttpRequest") {
            // The address is given later, to `open`.
            self.net_events.push(NetEvent { line, known: false, needs_module: false });
        }
        if matches!(it.callee.get_inner_expression(), Expression::Identifier(id) if id.name == "URL")
            && let Some(first) = it.arguments.first().and_then(Argument::as_expression).and_then(fold)
            && (first.starts_with("file:") || first.starts_with("../"))
        {
            self.out.observed.insert("fs.outside");
            self.push(
                "code.fs_outside",
                Class::Review,
                Some(line),
                format!("names `{}`, a place outside the plugin", shorten(&first)),
            );
        }
        if matches!(it.callee.get_inner_expression(), Expression::Identifier(id) if matches!(id.name.as_str(), "WebSocket" | "EventSource"))
        {
            self.net_events.push(NetEvent { line, known: destination_known(&it.arguments), needs_module: false });
        }
        match it.callee.get_inner_expression() {
            Expression::Identifier(callee) if callee.name == "Function" => {
                self.eval_call("`new Function`", &it.arguments, line);
                self.visit_arguments(&it.arguments);
                return;
            }
            Expression::Identifier(callee) if matches!(callee.name.as_str(), "Worker" | "SharedWorker") => {
                // A worker started with something that is not a literal runs code that is not in the file.
                let literal = it.arguments.first().and_then(Argument::as_expression).is_some_and(literal_path);
                if !literal {
                    self.flags.eval_nonliteral = true;
                    self.flags.eval_line = line;
                }
            }
            Expression::Identifier(callee) if callee.name == "Script" => {
                self.eval_call("`new Script`", &it.arguments, line);
            }
            Expression::StaticMemberExpression(member) if member.property.name == "Script" => {
                self.eval_call("`new vm.Script`", &it.arguments, line);
            }
            _ => {}
        }
        walk::walk_new_expression(self, it);
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        let line = self.line(it.span.start);
        if let Some(spec) = fold(&it.source) {
            self.judge_load(it.span.start, &spec, line);
        }
        self.load(&it.source, "`import(...)`", line);
        walk::walk_import_expression(self, it);
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        let line = self.line(it.span.start);
        self.module_spec(it.source.value.as_str(), line, false);
        let source = it.source.value.as_str();
        if source.strip_prefix("node:").unwrap_or(source) == "process" {
            // `import { dlopen } from 'node:process'` is `process.dlopen`.
            for specifier in it.specifiers.iter().flatten() {
                if let ImportDeclarationSpecifier::ImportSpecifier(spec) = specifier {
                    self.named_member("process", spec.imported.name().as_str(), line, 0, false);
                }
            }
        }
        self.in_import = true;
        walk::walk_import_declaration(self, it);
        self.in_import = false;
    }

    fn visit_export_named_declaration(&mut self, it: &ExportNamedDeclaration<'a>) {
        if let Some(source) = &it.source {
            let line = self.line(it.span.start);
            self.module_spec(source.value.as_str(), line, false);
            if unsafe_builtin(source.value.as_str()) {
                self.indirect_use(
                    &format!("the module `{}` that is exported here", shorten(source.value.as_str())),
                    line,
                    true,
                );
            }
        }
        if let Some(oxc_ast::ast::Declaration::VariableDeclaration(declaration)) = &it.declaration {
            // `export const cp = await import('node:child_process')`: the name leaves the file.
            for declarator in &declaration.declarations {
                if let Some(init) = &declarator.init
                    && let Some(start) = unsafe_load(init)
                {
                    let line = self.line(declarator.span.start);
                    self.indirect_use("a module that is not safe and is exported as a name", line, true);
                    self.judged_loads.insert(start);
                }
            }
        }
        walk::walk_export_named_declaration(self, it);
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        let line = self.line(it.span.start);
        self.module_spec(it.source.value.as_str(), line, false);
        if unsafe_builtin(it.source.value.as_str()) {
            self.indirect_use(
                &format!("the module `{}` that is exported here", shorten(it.source.value.as_str())),
                line,
                true,
            );
        }
        walk::walk_export_all_declaration(self, it);
    }
}
