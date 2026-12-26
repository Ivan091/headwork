//! The files a GitHub pull request changes, as a loop's merge reads them: apart from [`crate::git`], so that
//! `[loop] ask_paths` can name them.

use crate::git::{GitHostError, split_pr_url};

/// The most files the host lists of one pull request; a longer one is cut off without a word.
const FILES_CAP: usize = 3000;

/// How the file list is asked for: `gh`'s arguments and the command as an error shows it.
type Ask<'a> = &'a dyn Fn(&[String], &str) -> Result<String, GitHostError>;

/// The files the pull request at `url` changes, asked through `run`, a renamed file under both its names.
pub(crate) fn read(run: Ask<'_>, url: &str) -> Result<Vec<String>, GitHostError> {
    let (host, owner, name, number) = split_pr_url(url).ok_or_else(|| GitHostError::Failed {
        command: "api pulls/files".to_owned(),
        message: format!("`{url}` is not a pull request URL"),
    })?;
    let shown = format!("api repos/{owner}/{name}/pulls/{number}/files");
    let mut args = vec!["api".to_owned(), "--paginate".to_owned()];
    if host != "github.com" {
        args.extend(["--hostname".to_owned(), host]);
    }
    args.extend([
        format!("repos/{owner}/{name}/pulls/{number}/files?per_page=100"),
        "--jq".to_owned(),
        ".[] | [.filename, .previous_filename] | @json".to_owned(),
    ]);
    let text = run(&args, &shown)?;
    parse(&text).map_err(|message| GitHostError::Failed {
        command: shown,
        message,
    })
}

/// Reads one `[filename, previous_filename]` array per line.
fn parse(text: &str) -> Result<Vec<String>, String> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.len() >= FILES_CAP {
        return Err(format!(
            "the host lists no more than {FILES_CAP} files of a pull request"
        ));
    }
    let mut files = Vec::new();
    for line in lines {
        let names: Vec<Option<String>> =
            serde_json::from_str(line).map_err(|error| error.to_string())?;
        files.extend(names.into_iter().flatten());
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_list_names_a_renamed_file_twice_and_refuses_a_cut_one() {
        let text = "[\"a.rs\",null]\n[\"b.rs\",\"old/b.rs\"]\n";
        assert_eq!(
            parse(text),
            Ok(vec![
                "a.rs".to_owned(),
                "b.rs".to_owned(),
                "old/b.rs".to_owned()
            ])
        );
        assert!(parse(&"[\"a\",null]\n".repeat(FILES_CAP)).is_err());
        assert!(parse("not json").is_err());
    }
}
