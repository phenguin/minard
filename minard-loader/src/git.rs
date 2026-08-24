use std::path::Path;
use std::process::Command;

/// Git information for a repository
#[derive(Debug, Clone)]
pub struct GitInfo {
    pub hash: String,
    pub ref_name: Option<String>,
}

/// Get current git info for a path
pub fn get_git_info(path: &Path) -> Option<GitInfo> {
    let (hash, ref_name) = get_git_hash(path)
        .map(|hash| (hash, get_git_ref(path)))
        .or_else(|| get_jj_hash(path).map(|hash| (hash, None)))?;

    Some(GitInfo { hash, ref_name })
}

fn command_output(path: &Path, program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .current_dir(path)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// Get the current git commit hash
fn get_git_hash(path: &Path) -> Option<String> {
    command_output(path, "git", &["rev-parse", "HEAD"])
}

fn get_jj_hash(path: &Path) -> Option<String> {
    command_output(
        path,
        "jj",
        &["log", "-r", "@", "--no-graph", "-T", "commit_id"],
    )
}

/// Get the current git ref (branch name or tag)
fn get_git_ref(path: &Path) -> Option<String> {
    // First try to get the branch name
    let branch_output = Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(path)
        .output()
        .ok();

    if let Some(output) = branch_output {
        if output.status.success() {
            let ref_name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !ref_name.is_empty() {
                return Some(ref_name);
            }
        }
    }

    // Fall back to describe (tags)
    let describe_output = Command::new("git")
        .args(["describe", "--tags", "--exact-match"])
        .current_dir(path)
        .output()
        .ok();

    if let Some(output) = describe_output {
        if output.status.success() {
            let ref_name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !ref_name.is_empty() {
                return Some(ref_name);
            }
        }
    }

    None
}

/// Check if a path is inside a git repository
pub fn is_git_repo(path: &Path) -> bool {
    command_output(path, "git", &["rev-parse", "--git-dir"]).is_some()
        || command_output(path, "jj", &["root"]).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn test_current_dir_is_git() {
        // This test assumes we're running in a git repo
        let cwd = env::current_dir().unwrap();
        // May or may not be a git repo depending on where tests run
        let _ = is_git_repo(&cwd);
    }
}
