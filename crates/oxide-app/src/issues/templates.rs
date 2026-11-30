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

    for line in content.lines() {
        if line.starts_with(' ') || line.starts_with('\t') || line.trim().starts_with('-') {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            match k.trim() {
                "name" => name = strip_quotes(v),
                "description" => description = strip_quotes(v),
                "title" => title = strip_quotes(v),
                "labels" => labels = parse_inline_list(v),
                "assignees" => assignees = parse_inline_list(v),
                _ => {}
            }
        }
    }

    if name.is_empty() {
        return None;
    }

    Some(ParsedIssueTemplate {
        file_name: file_name.to_string(),
        name,
        description,
        title,
        body: String::new(),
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
}
