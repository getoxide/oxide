//! Errors of the New Terminal picker's forms: which field each is about, and words that say
//! what to do about it.

use oxide_core::Error;

/// The field a picker error is about: it is shown under that field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerField {
    /// The list of places, for errors of Add local folder.
    Places,
    /// The new Project's name.
    Name,
    /// The Git URL to clone.
    Url,
    /// The parent folder a Project is created or cloned in.
    Parent,
    /// The GitHub repository search and its results.
    Github,
}

/// An error and the field it is shown under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: PickerField,
    pub message: String,
}

impl FieldError {
    pub fn new(field: PickerField, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// The picker form that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerForm {
    NewProject,
    CloneUrl,
    CloneGithub,
}

/// Where to show `err`, returned by Core for `form`, and how to say it.
pub fn form_error(form: PickerForm, err: &Error) -> FieldError {
    let text = err.to_string();
    let detail = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if matches!(err, Error::Io { .. }) {
        return FieldError::new(
            PickerField::Parent,
            "Oxide cannot create a folder there. Choose another folder.",
        );
    }
    let exists = detail.ends_with(" already exists.");
    match form {
        PickerForm::NewProject if exists => FieldError::new(
            PickerField::Name,
            "A folder with this name already exists there. Choose another name.",
        ),
        PickerForm::NewProject if detail.ends_with(" is not a valid folder name.") => {
            FieldError::new(
                PickerField::Name,
                "Use a folder name without / or \\, other than . or ..",
            )
        }
        PickerForm::NewProject => FieldError::new(
            PickerField::Name,
            format!(
                "Oxide could not create the Project ({detail}). Try again or choose another folder."
            ),
        ),
        PickerForm::CloneUrl | PickerForm::CloneGithub if exists => FieldError::new(
            PickerField::Parent,
            "A folder named after this repository already exists there. Choose another folder.",
        ),
        PickerForm::CloneUrl if detail.starts_with("Not a Git URL") => {
            FieldError::new(PickerField::Url, detail)
        }
        PickerForm::CloneUrl if detail.starts_with("Cannot tell the repository name") => {
            FieldError::new(
                PickerField::Url,
                "Enter the URL of a repository, such as https://github.com/owner/repo.git.",
            )
        }
        PickerForm::CloneUrl => FieldError::new(
            PickerField::Url,
            format!(
                "Git could not clone it ({detail}). Check the URL and that you can access the repository."
            ),
        ),
        PickerForm::CloneGithub => FieldError::new(
            PickerField::Github,
            format!(
                "GitHub could not clone it ({detail}). Check that you can access the repository."
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn git(message: &str) -> Error {
        Error::Git(message.to_string())
    }

    fn io() -> Error {
        Error::Io {
            path: PathBuf::from("/synthetic/parent"),
            source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        }
    }

    #[test]
    fn a_new_project_error_goes_under_the_field_to_change() {
        assert_eq!(
            form_error(
                PickerForm::NewProject,
                &git("/synthetic/parent/demo already exists.")
            ),
            FieldError::new(
                PickerField::Name,
                "A folder with this name already exists there. Choose another name."
            )
        );
        assert_eq!(
            form_error(
                PickerForm::NewProject,
                &git("`a/b` is not a valid folder name.")
            ),
            FieldError::new(
                PickerField::Name,
                "Use a folder name without / or \\, other than . or .."
            )
        );
        assert_eq!(
            form_error(PickerForm::NewProject, &io()),
            FieldError::new(
                PickerField::Parent,
                "Oxide cannot create a folder there. Choose another folder."
            )
        );
    }

    #[test]
    fn a_clone_error_goes_under_the_url_or_the_folder() {
        let refused = "Not a Git URL Oxide can clone. Use an https://, ssh:// or git:// URL, user@host:path, or a local path.";
        assert_eq!(
            form_error(PickerForm::CloneUrl, &git(refused)),
            FieldError::new(PickerField::Url, refused)
        );
        assert_eq!(
            form_error(
                PickerForm::CloneUrl,
                &git("Cannot tell the repository name from `https://host/`.")
            ),
            FieldError::new(
                PickerField::Url,
                "Enter the URL of a repository, such as https://github.com/owner/repo.git."
            )
        );
        assert_eq!(
            form_error(
                PickerForm::CloneUrl,
                &git("/synthetic/parent/repo already exists.")
            ),
            FieldError::new(
                PickerField::Parent,
                "A folder named after this repository already exists there. Choose another folder."
            )
        );
        assert_eq!(
            form_error(PickerForm::CloneUrl, &io()).field,
            PickerField::Parent
        );
        assert_eq!(
            form_error(
                PickerForm::CloneUrl,
                &git("fatal: repository 'https://host/x.git/' not found\nmore detail")
            ),
            FieldError::new(
                PickerField::Url,
                "Git could not clone it (fatal: repository 'https://host/x.git/' not found). Check the URL and that you can access the repository."
            )
        );
    }

    #[test]
    fn a_github_clone_error_goes_under_the_repositories_or_the_folder() {
        assert_eq!(
            form_error(
                PickerForm::CloneGithub,
                &git("/synthetic/parent/repo already exists.")
            )
            .field,
            PickerField::Parent
        );
        assert_eq!(
            form_error(
                PickerForm::CloneGithub,
                &Error::Github("gh: authentication required".to_string())
            ),
            FieldError::new(
                PickerField::Github,
                "GitHub could not clone it (gh: authentication required). Check that you can access the repository."
            )
        );
    }
}
