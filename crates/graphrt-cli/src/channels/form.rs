//! A form with several fields, filled in one message at a time.
//!
//! The channel asks for one field, reads the reply as that field's type (a
//! number, a date, one of the options, yes or no, text), and asks again when it
//! does not fit. When every field has a value it asks which action to take (when
//! the node has several), and the answer is the input the `human-input` node
//! resumes with. The steps are pure: [`FormRun::reply`] takes a message and says
//! what to send next, so that the channel code only has to carry it.

use serde_json::{Map, Value as Json, json};

/// What a person types to leave a form.
const CANCEL_WORDS: [&str; 4] = ["cancel", "batal", "stop", "/cancel"];
/// What a person types to leave an optional field empty.
const SKIP_WORDS: [&str; 3] = ["skip", "lewati", "-"];

/// How the value of a field is read.
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Text,
    Number,
    Date,
    Boolean,
    Select(Vec<(String, Json)>),
}

/// One field of a form.
#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    name: String,
    label: String,
    kind: Kind,
    required: bool,
    default: Option<Json>,
}

/// The fields and actions of a `human-input` request, as a chat asks them.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    pub fields: Vec<FormField>,
    /// `(id, title)` of every action. Never empty.
    pub actions: Vec<(String, String)>,
}

impl Form {
    /// The form of the pause `data` of a `human-input` node, or `None` when it
    /// has a field that cannot be asked (no name).
    pub fn from_data(data: &Json, actions: Vec<(String, String)>) -> Option<Self> {
        let fields = data.get("fields").and_then(Json::as_array)?;
        let fields: Option<Vec<FormField>> = fields.iter().map(FormField::from_json).collect();
        let fields = fields.filter(|fields| !fields.is_empty())?;
        Some(Self { fields, actions })
    }
}

impl FormField {
    fn from_json(field: &Json) -> Option<Self> {
        let name = field.get("name").and_then(Json::as_str).map(str::trim).filter(|name| !name.is_empty())?;
        let label = field.get("label").and_then(Json::as_str).map(str::trim).filter(|label| !label.is_empty());
        let options: Vec<(String, Json)> = field
            .get("options")
            .and_then(Json::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|option| {
                let value = option.get("value").cloned().unwrap_or_else(|| option.clone());
                let title = option
                    .get("label")
                    .and_then(Json::as_str)
                    .map(str::to_owned)
                    .or_else(|| value.as_str().map(str::to_owned))
                    .unwrap_or_else(|| value.to_string());
                (title, value)
            })
            .collect();
        let kind = match field.get("type").and_then(Json::as_str).map(str::to_lowercase).as_deref() {
            _ if !options.is_empty() => Kind::Select(options),
            Some("number" | "integer" | "float") => Kind::Number,
            Some("date") => Kind::Date,
            Some("boolean" | "checkbox" | "bool") => Kind::Boolean,
            _ => Kind::Text,
        };
        Some(Self {
            name: name.to_owned(),
            label: label.unwrap_or(name).to_owned(),
            kind,
            required: field.get("required").and_then(Json::as_bool) == Some(true),
            default: field.get("default").filter(|default| !default.is_null()).cloned(),
        })
    }

    /// What is asked of the person for this field.
    fn question(&self, number: usize, of: usize) -> String {
        let hint = match &self.kind {
            Kind::Text => String::new(),
            Kind::Number => " (a number)".to_owned(),
            Kind::Date => " (a date, like 2026-03-31)".to_owned(),
            Kind::Boolean => " (yes or no)".to_owned(),
            Kind::Select(_) => String::new(),
        };
        let mut text = format!("({number}/{of}) {}{hint}", self.label);
        if let Kind::Select(options) = &self.kind {
            for (index, (title, _)) in options.iter().enumerate() {
                text.push_str(&format!("\n{}. {title}", index + 1));
            }
        }
        if !self.required || self.default.is_some() {
            text.push_str("\nReply `skip` to leave it out.");
        }
        text
    }

    /// The value a reply gives, or why it does not fit.
    fn parse(&self, reply: &str) -> Result<Json, String> {
        let reply = reply.trim();
        if SKIP_WORDS.contains(&reply.to_lowercase().as_str()) {
            return match (&self.default, self.required) {
                (Some(default), _) => Ok(default.clone()),
                (None, false) => Ok(Json::Null),
                (None, true) => Err(format!("{} is required.", self.label)),
            };
        }
        if reply.is_empty() {
            return Err(format!("{} cannot be empty.", self.label));
        }
        match &self.kind {
            Kind::Text => Ok(Json::from(reply)),
            Kind::Number => reply
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(Json::from)
                .ok_or_else(|| format!("`{reply}` is not a number. Write it like 12 or 12.5."))
                .map(|number| whole_if_whole(&number)),
            Kind::Date => parse_date(reply)
                .ok_or_else(|| format!("`{reply}` is not a date. Write it like 2026-03-31 (or 31/03/2026).")),
            Kind::Boolean => match reply.to_lowercase().as_str() {
                "yes" | "y" | "ya" | "true" | "1" => Ok(Json::Bool(true)),
                "no" | "n" | "tidak" | "false" | "0" => Ok(Json::Bool(false)),
                _ => Err(format!("`{reply}` is not yes or no.")),
            },
            Kind::Select(options) => pick_option(options, reply).ok_or_else(|| {
                format!("`{reply}` is not one of the options. Reply with a number from 1 to {}.", options.len())
            }),
        }
    }
}

/// `12.0` as `12`, so that a whole number reads as a whole number downstream.
fn whole_if_whole(number: &Json) -> Json {
    match number.as_f64() {
        Some(value) if value.fract() == 0.0 && value.abs() < 9.0e15 => Json::from(value as i64),
        _ => number.clone(),
    }
}

fn pick_option(options: &[(String, Json)], reply: &str) -> Option<Json> {
    let digits = reply.trim_start_matches('#').trim_end_matches(['.', ')']).trim();
    if let Ok(number) = digits.parse::<usize>() {
        return number.checked_sub(1).and_then(|index| options.get(index)).map(|(_, value)| value.clone());
    }
    let wanted = reply.to_lowercase();
    options.iter().find(|(title, _)| title.trim().to_lowercase() == wanted).map(|(_, value)| value.clone())
}

fn days_in(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// A real calendar date as `YYYY-MM-DD`, from `2026-03-31`, `31/03/2026` or `31-03-2026`.
fn parse_date(reply: &str) -> Option<Json> {
    let parts: Vec<&str> = reply.split(['-', '/', '.']).collect();
    let [first, second, third] = parts.as_slice() else { return None };
    let number = |text: &str| -> Option<i64> {
        (!text.is_empty() && text.len() <= 4 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse().ok())
            .flatten()
    };
    let (year, month, day) = if first.len() == 4 {
        (number(first)?, number(second)?, number(third)?)
    } else if third.len() == 4 {
        (number(third)?, number(second)?, number(first)?)
    } else {
        return None;
    };
    ((1..=12).contains(&month) && year >= 1 && (1..=days_in(year, month)).contains(&day))
        .then(|| Json::from(format!("{year:04}-{month:02}-{day:02}")))
}

/// What the channel does after a message in a form.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Say this, and wait for the next message.
    Ask(String),
    /// Every field has a value: resume the run with this input.
    Done(Json),
    /// The person left the form. The request stays open.
    Cancelled,
    /// The request's time limit passed: nothing is taken any more.
    TimedOut,
}

/// A form being filled in by one person.
#[derive(Clone, Debug, PartialEq)]
pub struct FormRun {
    form: Form,
    values: Map<String, Json>,
    /// The field asked now. `fields.len()` means the action is being asked.
    index: usize,
}

impl FormRun {
    pub fn new(form: Form) -> Self {
        Self { form, values: Map::new(), index: 0 }
    }

    /// What is kept of the form while it waits for the next message: the values so
    /// far and the index of the field asked now.
    pub fn progress(&self) -> (&Map<String, Json>, usize) {
        (&self.values, self.index)
    }

    /// The form of `form` again from what [`FormRun::progress`] kept, or `None`
    /// when it does not fit the form (the form changed, or the record is not
    /// one this code wrote): a value of a field not yet asked, a field before
    /// the one asked without a value, or an index past the end.
    pub fn resume(form: Form, values: Map<String, Json>, index: usize) -> Option<Self> {
        if index > form.fields.len() {
            return None;
        }
        // Every field before the one asked has a value, and no other has.
        let given_before = form.fields.iter().take(index).all(|field| values.contains_key(&field.name));
        let known = values.keys().all(|name| form.fields.iter().take(index).any(|field| &field.name == name));
        (given_before && known).then_some(Self { form, values, index })
    }

    /// What is asked first, with how to leave.
    pub fn first_question(&self) -> String {
        format!("{}\n\nReply `cancel` to stop.", self.question())
    }

    fn question(&self) -> String {
        match self.form.fields.get(self.index) {
            Some(field) => field.question(self.index + 1, self.form.fields.len()),
            None => {
                let lines: Vec<String> = self
                    .form
                    .actions
                    .iter()
                    .enumerate()
                    .map(|(index, (_, title))| format!("{}. {title}", index + 1))
                    .collect();
                format!("Done. What do you want to do?\n{}", lines.join("\n"))
            }
        }
    }

    /// Take one message.
    pub fn reply(&mut self, text: &str) -> Step {
        if CANCEL_WORDS.contains(&text.trim().to_lowercase().as_str()) {
            return Step::Cancelled;
        }
        if let Some(field) = self.form.fields.get(self.index) {
            return match field.parse(text) {
                Ok(value) => {
                    self.values.insert(field.name.clone(), value);
                    self.index += 1;
                    self.advance()
                }
                Err(why) => Step::Ask(format!("{why}\n\n{}", self.question())),
            };
        }
        let digits = text.trim().trim_end_matches(['.', ')']).trim_start_matches('#');
        let wanted = text.trim().to_lowercase();
        let chosen = digits
            .parse::<usize>()
            .ok()
            .and_then(|number| number.checked_sub(1))
            .and_then(|index| self.form.actions.get(index))
            .or_else(|| self.form.actions.iter().find(|(_, title)| title.trim().to_lowercase() == wanted));
        match chosen {
            Some((id, _)) => Step::Done(self.input(id)),
            None => {
                Step::Ask(format!("Reply with a number from 1 to {}.\n\n{}", self.form.actions.len(), self.question()))
            }
        }
    }

    /// After a value: the next field, the action question, or the end.
    fn advance(&self) -> Step {
        if self.index < self.form.fields.len() {
            return Step::Ask(self.question());
        }
        match self.form.actions.as_slice() {
            [(id, _)] => Step::Done(self.input(id)),
            _ => Step::Ask(self.question()),
        }
    }

    fn input(&self, action: &str) -> Json {
        json!({ "action": action, "values": self.values })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn form(actions: &[(&str, &str)]) -> Form {
        let data = json!({"fields": [
            {"name": "amount", "label": "Amount", "type": "number", "required": true},
            {"name": "due", "label": "Due date", "type": "date", "required": true},
            {"name": "size", "label": "Size", "type": "select", "options": [{"value": "s", "label": "Small"}, "large"], "required": true},
            {"name": "paid", "type": "boolean"},
            {"name": "note", "label": "Note", "default": "none"}]});
        Form::from_data(&data, actions.iter().map(|(id, title)| ((*id).to_owned(), (*title).to_owned())).collect())
            .unwrap()
    }

    #[test]
    fn a_form_left_halfway_continues_where_it_was_and_a_record_that_does_not_fit_is_refused() {
        let mut run = FormRun::new(form(&[("send", "Send")]));
        ask(run.reply("12,5"));
        ask(run.reply("31/03/2026"));
        let (values, index) = run.progress();
        let (values, index) = (values.clone(), index);
        assert_eq!(index, 2);
        let mut again = FormRun::resume(form(&[("send", "Send")]), values.clone(), index).unwrap();
        assert_eq!(again.question(), run.question());
        assert!(ask(again.reply("1")).starts_with("(4/5) paid"));
        // A field before the one asked has no value: not a record of this form.
        let mut missing = values.clone();
        missing.remove("due");
        assert!(FormRun::resume(form(&[("send", "Send")]), missing, index).is_none());
        // A value of a field that was not asked yet.
        let mut early = values.clone();
        early.insert("paid".to_owned(), json!(true));
        assert!(FormRun::resume(form(&[("send", "Send")]), early, index).is_none());
        // An index past the end.
        assert!(FormRun::resume(form(&[("send", "Send")]), values, 9).is_none());
    }

    fn ask(step: Step) -> String {
        match step {
            Step::Ask(text) => text,
            other => panic!("expected a question, got {other:?}"),
        }
    }

    #[test]
    fn a_form_is_asked_one_field_at_a_time_and_ends_with_the_only_action() {
        let mut run = FormRun::new(form(&[("send", "Send")]));
        assert!(run.first_question().starts_with("(1/5) Amount (a number)"));
        assert!(ask(run.reply("12,5")).starts_with("(2/5) Due date"));
        assert!(ask(run.reply("31/03/2026")).starts_with("(3/5) Size\n1. Small\n2. large"));
        assert!(ask(run.reply("2")).starts_with("(4/5) paid (yes or no)"));
        assert!(ask(run.reply("ya")).contains("Reply `skip`"));
        assert_eq!(
            run.reply("skip"),
            Step::Done(json!({"action": "send", "values":
                {"amount": 12.5, "due": "2026-03-31", "size": "large", "paid": true, "note": "none"}}))
        );
    }

    #[test]
    fn a_value_that_does_not_fit_is_asked_again_and_nothing_is_kept() {
        let mut run = FormRun::new(form(&[("send", "Send")]));
        let again = ask(run.reply("twelve"));
        assert!(again.starts_with("`twelve` is not a number") && again.contains("(1/5) Amount"), "{again}");
        assert!(ask(run.reply("")).contains("cannot be empty"));
        // A required field without a default cannot be skipped.
        assert!(ask(run.reply("skip")).contains("Amount is required"));
        assert!(ask(run.reply("10")).starts_with("(2/5)"));
        for bad in ["2026-02-30", "2026-13-01", "tomorrow", "31/02/2026", "1/1/26"] {
            assert!(ask(run.reply(bad)).contains("is not a date"), "{bad}");
        }
        assert!(ask(run.reply("2026-02-28")).starts_with("(3/5)"));
        assert!(ask(run.reply("9")).contains("Reply with a number from 1 to 2"));
        assert!(ask(run.reply("medium")).contains("not one of the options"));
        assert!(ask(run.reply("1")).starts_with("(4/5)"));
        assert!(ask(run.reply("maybe")).contains("not yes or no"));
    }

    #[test]
    fn leap_days_are_real_dates() {
        assert_eq!(parse_date("2028-02-29"), Some(json!("2028-02-29")));
        assert_eq!(parse_date("29-02-2027"), None);
        assert_eq!(parse_date("2100-02-29"), None);
    }

    #[test]
    fn several_actions_are_asked_last_and_the_form_can_be_left_at_any_step() {
        let mut run = FormRun::new(form(&[("send", "Send"), ("hold", "Hold")]));
        for reply in ["3", "2026-01-31", "small", "no"] {
            assert!(matches!(run.reply(reply), Step::Ask(_)), "{reply}");
        }
        assert!(ask(run.reply("skip")).starts_with("Done. What do you want to do?\n1. Send\n2. Hold"));
        assert!(ask(run.reply("3")).contains("Reply with a number from 1 to 2"));
        let Step::Done(input) = run.reply("hold") else { panic!("an action") };
        assert_eq!(input["action"], "hold");
        assert_eq!(input["values"]["size"], "s");
        assert_eq!(input["values"]["amount"], 3);

        let mut leaving = FormRun::new(form(&[("send", "Send")]));
        leaving.reply("5");
        assert_eq!(leaving.reply(" Batal "), Step::Cancelled);
    }

    #[test]
    fn a_form_with_a_nameless_field_cannot_be_asked() {
        let data = json!({"fields": [{"name": "a"}, {"label": "b"}]});
        assert!(Form::from_data(&data, vec![("send".into(), "Send".into())]).is_none());
        assert!(Form::from_data(&json!({"fields": []}), vec![]).is_none());
    }
}
