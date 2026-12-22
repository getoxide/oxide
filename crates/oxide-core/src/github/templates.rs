//! Parser for `.github/ISSUE_TEMPLATE` Markdown, YAML form, and `config.yml` files.

use std::collections::HashMap;

use super::IssueTemplateFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactLink {
    pub name: String,
    pub url: String,
    pub about: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckboxOption {
    pub label: String,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormElement {
    Markdown {
        value: String,
    },
    Input {
        id: String,
        label: String,
        description: String,
        placeholder: String,
        value: String,
        required: bool,
    },
    Textarea {
        id: String,
        label: String,
        description: String,
        placeholder: String,
        value: String,
        render: Option<String>,
        required: bool,
    },
    Dropdown {
        id: String,
        label: String,
        description: String,
        options: Vec<String>,
        default_index: Option<usize>,
        multiple: bool,
        required: bool,
    },
    Checkboxes {
        id: String,
        label: String,
        description: String,
        options: Vec<CheckboxOption>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormAnswer {
    Text(String),
    Multi(Vec<String>),
    Checks(Vec<bool>),
}

pub type FormAnswers = HashMap<String, FormAnswer>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedIssueTemplate {
    pub file_name: String,
    pub name: String,
    pub description: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub form: Option<Vec<FormElement>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueTemplateSet {
    pub blank_issues_enabled: bool,
    pub contact_links: Vec<ContactLink>,
    pub templates: Vec<ParsedIssueTemplate>,
}

/// Parses `.github/ISSUE_TEMPLATE` files into selectable templates, contact links, and blank-issue config.
pub fn parse_issue_templates(files: &[IssueTemplateFile]) -> IssueTemplateSet {
    let mut blank_issues_enabled = true;
    let mut contact_links = Vec::new();
    let mut templates = Vec::new();

    for file in files {
        let lower = file.name.to_ascii_lowercase();
        if lower == "config.yml" || lower == "config.yaml" {
            let (blank, links) = parse_config_yml(&file.content);
            blank_issues_enabled = blank;
            contact_links = links;
            continue;
        }

        if lower.ends_with(".md") {
            if let Some(parsed) = parse_markdown_template(&file.name, &file.content) {
                templates.push(parsed);
            }
        } else if (lower.ends_with(".yml") || lower.ends_with(".yaml"))
            && let Some(parsed) = parse_yaml_form_template(&file.name, &file.content)
        {
            templates.push(parsed);
        }
    }

    IssueTemplateSet {
        blank_issues_enabled,
        contact_links,
        templates,
    }
}

fn parse_config_yml(content: &str) -> (bool, Vec<ContactLink>) {
    let mut blank_issues_enabled = true;
    let mut links = Vec::new();
    let mut in_links = false;
    let mut current: Option<ContactLink> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') && !trimmed.starts_with('-') {
            if let Some(link) = current.take()
                && !link.name.is_empty()
                && !link.url.is_empty()
            {
                links.push(link);
            }
            in_links = false;
            if let Some((k, v)) = line.split_once(':') {
                match k.trim() {
                    "blank_issues_enabled" => {
                        blank_issues_enabled = v.trim().eq_ignore_ascii_case("true");
                    }
                    "contact_links" => in_links = true,
                    _ => {}
                }
            }
            continue;
        }
        if !in_links {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("- ") {
            if let Some(link) = current.take()
                && !link.name.is_empty()
                && !link.url.is_empty()
            {
                links.push(link);
            }
            let mut next = ContactLink {
                name: String::new(),
                url: String::new(),
                about: String::new(),
            };
            if let Some((k, v)) = rest.split_once(':') {
                match k.trim() {
                    "name" => next.name = strip_quotes(v),
                    "url" => next.url = strip_quotes(v),
                    "about" => next.about = strip_quotes(v),
                    _ => {}
                }
            }
            current = Some(next);
        } else if let Some(link) = current.as_mut()
            && let Some((k, v)) = trimmed.split_once(':')
        {
            match k.trim() {
                "name" => link.name = strip_quotes(v),
                "url" => link.url = strip_quotes(v),
                "about" => link.about = strip_quotes(v),
                _ => {}
            }
        }
    }
    if let Some(link) = current.take()
        && !link.name.is_empty()
        && !link.url.is_empty()
    {
        links.push(link);
    }
    (blank_issues_enabled, links)
}

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

/// The value of a YAML key: the text beside it or, after `|` or `>`, the more indented lines
/// that follow, which are taken from `lines`. `indent` is the key's own.
fn scalar<'a>(
    raw: &str,
    indent: usize,
    lines: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>,
) -> String {
    // The mark may be followed by how to indent and end the block, and by a comment.
    let header = raw.split(" #").next().unwrap_or_default().trim();
    let folded = match header.strip_prefix(['|', '>']) {
        Some(rest) if rest.chars().all(|c| matches!(c, '-' | '+' | '1'..='9')) => {
            header.starts_with('>')
        }
        _ => return strip_quotes(raw),
    };
    let depth = |line: &str| line.len() - line.trim_start().len();
    let mut block: Vec<&str> = Vec::new();
    while let Some(line) = lines.next_if(|line| line.trim().is_empty() || depth(line) > indent) {
        block.push(line);
    }
    let margin = block
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| depth(line))
        .min()
        .unwrap_or(0);
    let block: Vec<&str> = block
        .into_iter()
        .map(|line| line.get(margin..).unwrap_or_default())
        .collect();
    if !folded {
        return block.join("\n").trim_end().to_string();
    }
    // A folded block joins its lines with spaces; a blank line starts a new one.
    let mut text = String::new();
    for line in block {
        if line.trim().is_empty() {
            text.push('\n');
        } else {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push(' ');
            }
            text.push_str(line.trim_end());
        }
    }
    text.trim_end().to_string()
}

fn parse_inline_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner
            .split(',')
            .map(strip_quotes)
            .filter(|s| !s.is_empty())
            .collect();
    }
    let single = strip_quotes(trimmed);
    if single.is_empty() {
        Vec::new()
    } else {
        vec![single]
    }
}

fn parse_markdown_template(file_name: &str, content: &str) -> Option<ParsedIssueTemplate> {
    let mut lines = content.lines();
    if lines.next()?.trim() != "---" {
        return Some(ParsedIssueTemplate {
            file_name: file_name.to_string(),
            name: file_name.to_string(),
            description: String::new(),
            title: String::new(),
            body: content.trim().to_string(),
            labels: Vec::new(),
            assignees: Vec::new(),
            form: None,
        });
    }

    let mut name = String::new();
    let mut description = String::new();
    let mut title = String::new();
    let mut labels = Vec::new();
    let mut assignees = Vec::new();
    let mut body_lines = Vec::new();
    let mut in_frontmatter = true;

    for line in lines {
        if in_frontmatter {
            if line.trim() == "---" {
                in_frontmatter = false;
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let val = strip_quotes(v);
                match k.trim() {
                    "name" => name = val,
                    "about" | "description" => description = val,
                    "title" => title = val,
                    "labels" => labels = parse_inline_list(v),
                    "assignees" => assignees = parse_inline_list(v),
                    _ => {}
                }
            }
        } else {
            body_lines.push(line);
        }
    }

    if name.is_empty() {
        name = file_name.to_string();
    }

    Some(ParsedIssueTemplate {
        file_name: file_name.to_string(),
        name,
        description,
        title,
        body: body_lines.join("\n").trim().to_string(),
        labels,
        assignees,
        form: None,
    })
}

fn parse_yaml_form_template(file_name: &str, content: &str) -> Option<ParsedIssueTemplate> {
    let mut name = String::new();
    let mut description = String::new();
    let mut title = String::new();
    let mut labels = Vec::new();
    let mut assignees = Vec::new();
    let mut in_body = false;

    #[derive(Default)]
    struct YamlField {
        kind: String,
        id: String,
        label: String,
        description: String,
        placeholder: String,
        value: String,
        render: Option<String>,
        options: Vec<(String, bool)>,
        default_index: Option<usize>,
        multiple: bool,
        required: bool,
        in_options: bool,
        in_validations: bool,
    }

    let mut fields: Vec<YamlField> = Vec::new();
    let mut current: Option<YamlField> = None;
    let mut lines = content.lines().peekable();

    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 && !trimmed.starts_with('-') {
            if in_body && let Some(field) = current.take() {
                fields.push(field);
            }
            in_body = false;
            if let Some((k, v)) = line.split_once(':') {
                match k.trim() {
                    "name" => name = strip_quotes(v),
                    "description" => description = strip_quotes(v),
                    "title" => title = strip_quotes(v),
                    "labels" => labels = parse_inline_list(v),
                    "assignees" => assignees = parse_inline_list(v),
                    "body" => in_body = true,
                    _ => {}
                }
            }
            continue;
        }
        if !in_body {
            continue;
        }
        if indent <= 2
            && let Some(rest) = trimmed.strip_prefix("- ")
        {
            if let Some(field) = current.take() {
                fields.push(field);
            }
            let mut field = YamlField::default();
            if let Some((k, v)) = rest.split_once(':')
                && k.trim() == "type"
            {
                field.kind = strip_quotes(v);
            }
            current = Some(field);
            continue;
        }
        let Some(field) = current.as_mut() else {
            continue;
        };

        if field.in_options && indent >= 6 && trimmed.starts_with("- ") {
            let item = trimmed.strip_prefix("- ").unwrap_or_default();
            if let Some((k, v)) = item.split_once(':')
                && k.trim() == "label"
            {
                field.options.push((strip_quotes(v), false));
            } else {
                field.options.push((strip_quotes(item), false));
            }
            continue;
        }
        if field.in_options
            && indent >= 8
            && let Some((k, v)) = trimmed.split_once(':')
            && k.trim() == "required"
            && let Some(last) = field.options.last_mut()
        {
            last.1 = v.trim().eq_ignore_ascii_case("true");
            continue;
        }

        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            if indent <= 4 {
                field.in_options = false;
                field.in_validations = false;
            }
            match key {
                "type" => field.kind = strip_quotes(v),
                "id" => field.id = strip_quotes(v),
                "attributes" => {
                    field.in_options = false;
                    field.in_validations = false;
                }
                "validations" => {
                    field.in_validations = true;
                    field.in_options = false;
                }
                "options" => {
                    field.in_options = true;
                    field.in_validations = false;
                    let inline = parse_inline_list(v);
                    if !inline.is_empty() {
                        for o in inline {
                            field.options.push((o, false));
                        }
                        field.in_options = false;
                    }
                }
                "label" if !field.in_options => field.label = strip_quotes(v),
                "description" => field.description = scalar(v, indent, &mut lines),
                "placeholder" => field.placeholder = scalar(v, indent, &mut lines),
                "value" => field.value = scalar(v, indent, &mut lines),
                "render" => {
                    let r = strip_quotes(v);
                    if !r.is_empty() {
                        field.render = Some(r);
                    }
                }
                "default" => field.default_index = v.trim().parse::<usize>().ok(),
                "multiple" => field.multiple = v.trim().eq_ignore_ascii_case("true"),
                "required" if field.in_validations || indent <= 6 => {
                    field.required = v.trim().eq_ignore_ascii_case("true");
                }
                _ => {}
            }
        }
    }
    if let Some(field) = current.take() {
        fields.push(field);
    }

    if name.is_empty() {
        return None;
    }

    let mut form_elements = Vec::new();
    for (idx, field) in fields.into_iter().enumerate() {
        let id = if field.id.is_empty() {
            format!("field-{idx}")
        } else {
            field.id
        };
        match field.kind.as_str() {
            "markdown" => {
                if !field.value.is_empty() {
                    form_elements.push(FormElement::Markdown { value: field.value });
                }
            }
            "input" => {
                form_elements.push(FormElement::Input {
                    id,
                    label: field.label,
                    description: field.description,
                    placeholder: field.placeholder,
                    value: field.value,
                    required: field.required,
                });
            }
            "textarea" => {
                form_elements.push(FormElement::Textarea {
                    id,
                    label: field.label,
                    description: field.description,
                    placeholder: field.placeholder,
                    value: field.value,
                    render: field.render,
                    required: field.required,
                });
            }
            "dropdown" => {
                form_elements.push(FormElement::Dropdown {
                    id,
                    label: field.label,
                    description: field.description,
                    options: field.options.into_iter().map(|(l, _)| l).collect(),
                    default_index: field.default_index,
                    multiple: field.multiple,
                    required: field.required,
                });
            }
            "checkboxes" => {
                form_elements.push(FormElement::Checkboxes {
                    id,
                    label: field.label,
                    description: field.description,
                    options: field
                        .options
                        .into_iter()
                        .map(|(label, required)| CheckboxOption { label, required })
                        .collect(),
                });
            }
            _ => {}
        }
    }

    Some(ParsedIssueTemplate {
        file_name: file_name.to_string(),
        name,
        description,
        title,
        body: String::new(),
        labels,
        assignees,
        form: Some(form_elements),
    })
}

/// Initial answers for a YAML issue form.
pub fn initial_answers(form: &[FormElement]) -> FormAnswers {
    let mut answers = FormAnswers::new();
    for el in form {
        match el {
            FormElement::Markdown { .. } => {}
            FormElement::Input { id, value, .. } | FormElement::Textarea { id, value, .. } => {
                answers.insert(id.clone(), FormAnswer::Text(value.clone()));
            }
            FormElement::Dropdown {
                id,
                options,
                default_index,
                multiple,
                ..
            } => {
                if *multiple {
                    let chosen = default_index
                        .and_then(|i| options.get(i).cloned())
                        .into_iter()
                        .collect();
                    answers.insert(id.clone(), FormAnswer::Multi(chosen));
                } else {
                    // Without a default nothing is chosen: the question is still unanswered.
                    let chosen = default_index
                        .and_then(|i| options.get(i).cloned())
                        .unwrap_or_default();
                    answers.insert(id.clone(), FormAnswer::Text(chosen));
                }
            }
            FormElement::Checkboxes { id, options, .. } => {
                answers.insert(id.clone(), FormAnswer::Checks(vec![false; options.len()]));
            }
        }
    }
    answers
}

/// Ids of the questions with a required answer or checkbox still missing, in form order.
pub fn missing_required(form: &[FormElement], answers: &FormAnswers) -> Vec<String> {
    let mut missing = Vec::new();
    for el in form {
        match el {
            FormElement::Markdown { .. } => {}
            FormElement::Input { id, required, .. }
            | FormElement::Textarea { id, required, .. }
                if *required =>
            {
                let empty = match answers.get(id) {
                    Some(FormAnswer::Text(t)) => t.trim().is_empty(),
                    _ => true,
                };
                if empty {
                    missing.push(id.clone());
                }
            }
            FormElement::Dropdown { id, required, .. } if *required => {
                let empty = match answers.get(id) {
                    Some(FormAnswer::Text(t)) => t.trim().is_empty(),
                    Some(FormAnswer::Multi(v)) => v.is_empty(),
                    _ => true,
                };
                if empty {
                    missing.push(id.clone());
                }
            }
            FormElement::Checkboxes { id, options, .. } => {
                let checks = match answers.get(id) {
                    Some(FormAnswer::Checks(c)) => c.as_slice(),
                    _ => &[],
                };
                if options
                    .iter()
                    .enumerate()
                    .any(|(idx, opt)| opt.required && checks.get(idx).copied() != Some(true))
                {
                    missing.push(id.clone());
                }
            }
            _ => {}
        }
    }
    missing
}

/// Formats YAML form answers into the Markdown body GitHub produces on submission.
pub fn render_form_body(form: &[FormElement], answers: &FormAnswers) -> String {
    let mut sections = Vec::new();
    for el in form {
        match el {
            FormElement::Markdown { .. } => {}
            FormElement::Input { id, label, .. } => {
                let text = match answers.get(id) {
                    Some(FormAnswer::Text(t)) if !t.trim().is_empty() => t.trim().to_string(),
                    _ => "_No response_".to_string(),
                };
                sections.push(format!("### {label}\n\n{text}"));
            }
            FormElement::Textarea {
                id, label, render, ..
            } => {
                let body = match answers.get(id) {
                    Some(FormAnswer::Text(t)) if !t.trim().is_empty() => {
                        let trimmed = t.trim();
                        if let Some(lang) = render {
                            format!("```{lang}\n{trimmed}\n```")
                        } else {
                            trimmed.to_string()
                        }
                    }
                    _ => "_No response_".to_string(),
                };
                sections.push(format!("### {label}\n\n{body}"));
            }
            FormElement::Dropdown { id, label, .. } => {
                let val = match answers.get(id) {
                    Some(FormAnswer::Text(t)) if !t.trim().is_empty() => t.trim().to_string(),
                    Some(FormAnswer::Multi(v)) if !v.is_empty() => v.join(", "),
                    _ => "_No response_".to_string(),
                };
                sections.push(format!("### {label}\n\n{val}"));
            }
            FormElement::Checkboxes {
                id, label, options, ..
            } => {
                let checks = match answers.get(id) {
                    Some(FormAnswer::Checks(c)) => c.as_slice(),
                    _ => &[],
                };
                let lines: Vec<String> = options
                    .iter()
                    .enumerate()
                    .map(|(i, opt)| {
                        let mark = if checks.get(i).copied() == Some(true) {
                            "x"
                        } else {
                            " "
                        };
                        format!("- [{mark}] {}", opt.label)
                    })
                    .collect();
                sections.push(format!("### {label}\n\n{}", lines.join("\n")));
            }
        }
    }
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markdown_and_config_templates() {
        let files = vec![
            IssueTemplateFile {
                name: "config.yml".to_string(),
                content: "\
blank_issues_enabled: false
contact_links:
  - name: Discussions
    url: https://github.com/org/repo/discussions
    about: Ask questions here
"
                .to_string(),
            },
            IssueTemplateFile {
                name: "bug.md".to_string(),
                content: "---\nname: Bug report\nabout: Report a crash\ntitle: \"[Bug]: \"\nlabels: [bug, triage]\n---\nDescribe the bug.\n".to_string(),
            },
        ];
        let parsed = parse_issue_templates(&files);
        assert!(!parsed.blank_issues_enabled);
        assert_eq!(parsed.contact_links.len(), 1);
        assert_eq!(parsed.contact_links[0].name, "Discussions");
        assert_eq!(parsed.templates.len(), 1);
        assert_eq!(parsed.templates[0].name, "Bug report");
        assert_eq!(parsed.templates[0].title, "[Bug]: ");
        assert_eq!(parsed.templates[0].labels, vec!["bug", "triage"]);
        assert_eq!(parsed.templates[0].body, "Describe the bug.");
    }

    #[test]
    fn parses_yaml_form_body_fields_and_renders_answers() {
        let files = vec![IssueTemplateFile {
            name: "feature.yml".to_string(),
            content: "\
name: Feature request
description: Suggest an idea
title: \"[Feat]: \"
labels: [enhancement]
body:
  - type: markdown
    attributes:
      value: \"Thanks for suggesting!\"
  - type: textarea
    id: problem
    attributes:
      label: \"Problem\"
      placeholder: \"What is frustrating?\"
    validations:
      required: true
  - type: checkboxes
    id: terms
    attributes:
      label: \"Checklist\"
      options:
        - label: \"I searched existing issues\"
          required: true
"
            .to_string(),
        }];
        let parsed = parse_issue_templates(&files);
        assert_eq!(parsed.templates.len(), 1);
        let form = parsed.templates[0].form.as_ref().expect("form");
        let mut answers = initial_answers(form);
        assert_eq!(missing_required(form, &answers), ["problem", "terms"]);

        answers.insert("problem".into(), FormAnswer::Text("Too slow".into()));
        answers.insert("terms".into(), FormAnswer::Checks(vec![true]));
        assert!(missing_required(form, &answers).is_empty());

        let md = render_form_body(form, &answers);
        assert!(md.contains("### Problem\n\nToo slow"));
        assert!(md.contains("- [x] I searched existing issues"));
    }

    #[test]
    fn the_mark_of_a_block_may_say_more_than_where_it_starts() {
        for (mark, expected) in [("|2- # as typed", "One\nTwo"), (">+ # folded", "One Two")] {
            let mut lines = "    One\n    Two\nnext: key".lines().peekable();
            assert_eq!(scalar(mark, 0, &mut lines), expected);
            assert_eq!(lines.next(), Some("next: key"));
        }
        let mut none = "".lines().peekable();
        assert_eq!(scalar("|x| of a", 0, &mut none), "|x| of a");
    }

    #[test]
    fn a_block_of_text_in_a_form_is_read_whole() {
        let files = vec![IssueTemplateFile {
            name: "bug.yml".to_string(),
            content: "\
name: Bug
description: A bug
body:
  - type: markdown
    attributes:
      value: |
        ## Before you start

        - Search: the issues
  - type: textarea
    id: what
    attributes:
      label: What happened
      description: >
        Tell us
        everything.
      value: |-
        1. Open
          2. Close
    validations:
      required: true
"
            .to_string(),
        }];
        let parsed = parse_issue_templates(&files);
        let form = parsed.templates[0].form.as_ref().expect("form");
        assert_eq!(
            form[0],
            FormElement::Markdown {
                value: "## Before you start\n\n- Search: the issues".into()
            }
        );
        assert_eq!(
            form[1],
            FormElement::Textarea {
                id: "what".into(),
                label: "What happened".into(),
                description: "Tell us everything.".into(),
                placeholder: String::new(),
                value: "1. Open\n  2. Close".into(),
                render: None,
                required: true,
            }
        );
    }

    #[test]
    fn a_single_choice_without_a_default_starts_unanswered() {
        let form = [FormElement::Dropdown {
            id: "os".into(),
            label: "System".into(),
            description: String::new(),
            options: vec!["macOS".into(), "Linux".into()],
            default_index: None,
            multiple: false,
            required: true,
        }];
        assert_eq!(missing_required(&form, &initial_answers(&form)), ["os"]);
    }
}
