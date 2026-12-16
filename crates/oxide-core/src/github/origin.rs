//! Whether a pull request a Terminal shows is one the user just opened.

use super::{Gh, parse, text};
use crate::{Result, git};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How far GitHub's clock may run behind this machine's.
const CLOCK_SKEW: Duration = Duration::from_secs(5);

/// The fields that tell whose a pull request is, and from when.
const ORIGIN_FIELDS: &str = "number,url,state,author,createdAt";

/// A pull request the user just opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPullRequest {
    pub number: u32,
    /// As [`pull_request_link`] spells it.
    pub url: String,
}

/// The one spelling of a link to a pull request on github.com, without what may follow its
/// number; `None` for any other link. Owner and repository ignore case.
pub fn pull_request_link(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split(['/', '?', '#']);
    let (owner, repository) = (parts.next()?, parts.next()?);
    if parts.next()? != "pull" || owner.is_empty() || repository.is_empty() {
        return None;
    }
    let number: u32 = parts.next()?.parse().ok()?;
    Some(format!(
        "https://github.com/{}/{}/pull/{number}",
        owner.to_ascii_lowercase(),
        repository.to_ascii_lowercase()
    ))
}

/// The number of the pull request `link` points at, when it is open, of the repository of
/// `cwd`, by the signed-in user and no older than `since`.
pub fn new_pull_request(gh: &Gh, cwd: &Path, link: &str, since: SystemTime) -> Result<Option<u32>> {
    let Some(link) = pull_request_link(link) else {
        return Ok(None);
    };
    let Some((_, number)) = link.rsplit_once('/') else {
        return Ok(None);
    };
    gh.require_ready(cwd)?;
    let out = gh.run(cwd, &["pr", "view", number, "--json", ORIGIN_FIELDS])?;
    let found = new_of_viewer(gh, cwd, &parse(&out)?, since);
    // `gh` reads the number in the checkout's repository: the link must be that one.
    Ok(found.filter(|pr| pr.url == link).map(|pr| pr.number))
}

/// The newest pull request of the branch checked out in `folder` that the signed-in user opened
/// no earlier than `since`.
pub fn new_pull_request_on_branch(
    gh: &Gh,
    folder: &Path,
    since: SystemTime,
) -> Result<Option<NewPullRequest>> {
    let Some(branch) = git::current_branch(folder)? else {
        return Ok(None);
    };
    gh.require_ready(folder)?;
    let out = gh.run(
        folder,
        &[
            "pr",
            "list",
            "--head",
            &branch,
            "--author",
            "@me",
            "--state",
            "open",
            "--json",
            ORIGIN_FIELDS,
        ],
    )?;
    Ok(parse(&out)?
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| new_of_viewer(gh, folder, row, since))
        .max_by_key(|pr| pr.number))
}

fn new_of_viewer(
    gh: &Gh,
    cwd: &Path,
    row: &serde_json::Value,
    since: SystemTime,
) -> Option<NewPullRequest> {
    let created = unix_seconds(&text(&row["createdAt"]))?;
    let since = since.duration_since(UNIX_EPOCH).ok()?;
    let new = created >= since.saturating_sub(CLOCK_SKEW).as_secs();
    let open = text(&row["state"]) == "OPEN";
    if !new || !open || Some(text(&row["author"]["login"])) != super::viewer_login(gh, cwd) {
        return None;
    }
    Some(NewPullRequest {
        number: u32::try_from(row["number"].as_u64()?).ok()?,
        url: pull_request_link(&text(&row["url"]))?,
    })
}

/// Seconds since the Unix epoch of a GitHub timestamp, `2026-03-01T12:00:00Z`.
fn unix_seconds(timestamp: &str) -> Option<u64> {
    let field = |from: usize, to: usize| timestamp.get(from..to)?.parse::<u64>().ok();
    let (year, month, day) = (field(0, 4)?, field(5, 7)?, field(8, 10)?);
    let (hour, minute, second) = (field(11, 13)?, field(14, 16)?, field(17, 19)?);
    if !(1..=12).contains(&month) || year < 1970 {
        return None;
    }
    // Days from the civil date, counting years from March so a leap day ends one.
    let year = if month <= 2 { year - 1 } else { year };
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day.checked_sub(1)?;
    let days = year * 365 + year / 4 - year / 100 + year / 400 + day_of_year - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}
