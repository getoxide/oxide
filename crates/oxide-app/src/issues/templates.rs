//! Parser for `.github/ISSUE_TEMPLATE` Markdown, YAML form, and `config.yml` files.

use oxide_core::IssueTemplateFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedIssueTemplate {
    pub file_name: String,
    pub name: String,
    pub description: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueTemplateSet {
    pub blank_issues_enabled: bool,
    pub templates: Vec<ParsedIssueTemplate>,
}

/// Parses `.github/ISSUE_TEMPLATE` files into selectable templates and blank-issue config.
pub fn parse_issue_templates(files: &[IssueTemplateFile]) -> IssueTemplateSet {
    let mut blank_issues_enabled = true;
    let mut templates = Vec::new();

    for file in files {
        let lower = file.name.to_ascii_lowercase();
        if lower == "config.yml" || lower == "config.yaml" {
            for line in file.content.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("blank_issues_enabled:") {
                    blank_issues_enabled = rest.trim().eq_ignore_ascii_case("true");
                }
            }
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
        templates,
    }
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
        label: String,
        description: String,
        placeholder: String,
        value: String,
    }
    let mut fields: Vec<YamlField> = Vec::new();
    let mut current: Option<YamlField> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') && !trimmed.starts_with('-') {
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
        if let Some(rest) = trimmed.strip_prefix("- ") {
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
        if let Some(field) = current.as_mut()
            && let Some((k, v)) = trimmed.split_once(':')
        {
            match k.trim() {
                "type" => field.kind = strip_quotes(v),
                "label" => field.label = strip_quotes(v),
                "description" => field.description = strip_quotes(v),
                "placeholder" => field.placeholder = strip_quotes(v),
                "value" => field.value = strip_quotes(v),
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

    let mut sections = Vec::new();
    for field in fields {
        if field.kind == "markdown" {
            if !field.value.is_empty() {
                sections.push(field.value);
            }
            continue;
        }
        if field.label.is_empty() {
            continue;
        }
        let mut block = format!("### {}", field.label);
        let hint = if !field.value.is_empty() {
            &field.value
        } else if !field.placeholder.is_empty() {
            &field.placeholder
        } else {
            &field.description
        };
        if !hint.is_empty() {
            block.push_str("\n\n");
            block.push_str(hint);
        }
        sections.push(block);
    }

    Some(ParsedIssueTemplate {
        file_name: file_name.to_string(),
        name,
        description,
        title,
        body: sections.join("\n\n"),
        labels,
        assignees,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markdown_and_config_templates() {
        let files = vec![
            IssueTemplateFile {
                name: "config.yml".to_string(),
                content: "blank_issues_enabled: false\n".to_string(),
            },
            IssueTemplateFile {
                name: "bug.md".to_string(),
                content: "---\nname: Bug report\nabout: Report a crash\ntitle: \"[Bug]: \"\nlabels: [bug, triage]\n---\nDescribe the bug.\n".to_string(),
            },
        ];
        let parsed = parse_issue_templates(&files);
        assert!(!parsed.blank_issues_enabled);
        assert_eq!(parsed.templates.len(), 1);
        assert_eq!(parsed.templates[0].name, "Bug report");
        assert_eq!(parsed.templates[0].title, "[Bug]: ");
        assert_eq!(parsed.templates[0].labels, vec!["bug", "triage"]);
        assert_eq!(parsed.templates[0].body, "Describe the bug.");
    }

    #[test]
    fn parses_yaml_form_body_fields() {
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
    attributes:
      label: \"Problem\"
      placeholder: \"What is frustrating?\"
"
            .to_string(),
        }];
        let parsed = parse_issue_templates(&files);
        assert_eq!(parsed.templates.len(), 1);
        assert_eq!(parsed.templates[0].name, "Feature request");
        assert!(parsed.templates[0].body.contains("Thanks for suggesting!"));
        assert!(parsed.templates[0].body.contains("### Problem"));
        assert!(parsed.templates[0].body.contains("What is frustrating?"));
    }
}
