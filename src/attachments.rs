use crate::Result;
use serde::{Deserialize, Serialize};

pub const MAX_UPLOAD: usize = 4 * 1024 * 1024;
pub const MAX_SELECTION: usize = 4;
const MAX_KEPT_TEXT: usize = 24_000;

#[derive(Serialize, Deserialize, Clone)]
pub struct Attachment {
    pub name: String,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
pub struct FileQuestion {
    pub question: String,
    pub files: Vec<Attachment>,
}

pub async fn upload(name: &str, bytes: Vec<u8>) -> Result<Attachment> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > 160
        || name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err("Choose a file with a plain filename of up to 160 characters".into());
    }
    if bytes.is_empty() || bytes.len() > MAX_UPLOAD {
        return Err("Choose a file between 1 byte and 4 MiB".into());
    }
    let text = if bytes.starts_with(b"%PDF-") {
        let output = crate::tools::run(
            "pdftotext",
            &["-f", "1", "-l", "30", "-enc", "UTF-8", "-", "-"],
            Some(bytes),
            512 * 1024,
        )
        .await?;
        String::from_utf8(output)?
    } else if name.to_ascii_lowercase().ends_with(".docx") && bytes.starts_with(b"PK\x03\x04") {
        let output = crate::tools::run(
            "python3",
            &["-I", "-c", DOCX_TEXT],
            Some(bytes),
            512 * 1024,
        )
        .await
        .map_err(
            |_| "Could not read this DOCX. Check that it contains text and is not encrypted.",
        )?;
        String::from_utf8(output)?
    } else {
        if bytes.contains(&0) {
            return Err("Choose a text PDF, DOCX, or UTF-8 text file".into());
        }
        String::from_utf8(bytes).map_err(|_| "Choose a text PDF, DOCX, or UTF-8 text file")?
    };
    let text = text.trim();
    if text.is_empty() {
        return Err("No readable text found in this file".into());
    }
    let text = text.chars().take(MAX_KEPT_TEXT).collect();
    Ok(Attachment {
        name: name.into(),
        text,
    })
}

pub fn evidence(request: &FileQuestion, tokens: u32) -> Result<String> {
    if request.question.is_empty()
        || request.question.starts_with('/')
        || request.question.len() > 4000
        || request.files.is_empty()
        || request.files.len() > MAX_SELECTION
    {
        return Err("File chat needs a question and between one and four attachments".into());
    }
    // Bound excerpts conservatively for small local contexts and split the budget fairly.
    let budget = (tokens as usize).saturating_sub(450) * 2;
    let per_file = budget.saturating_sub(request.question.len()) / request.files.len();
    if per_file < 60 {
        return Err("This question is too long for the configured model context".into());
    }
    Ok(request
        .files
        .iter()
        .map(|file| {
            let mut text: String = file
                .text
                .chars()
                .scan(0, |used, c| {
                    *used += c.len_utf8();
                    (*used <= per_file).then_some(c)
                })
                .collect();
            if text.len() < file.text.len() {
                text.push_str(" … [excerpt truncated]");
            }
            format!(
                "File {:?}\n{:?}",
                file.name.chars().take(160).collect::<String>(),
                text
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n"))
}

const DOCX_TEXT: &str = r#"
import io, sys, zipfile, xml.etree.ElementTree as xml
with zipfile.ZipFile(io.BytesIO(sys.stdin.buffer.read())) as document:
    part = document.getinfo("word/document.xml")
    if part.file_size > 2 * 1024 * 1024:
        sys.exit(1)
    data = document.read(part)
if b"<!DOCTYPE" in data.upper() or b"<!ENTITY" in data.upper():
    sys.exit(1)
root = xml.fromstring(data)
for paragraph in root.iter():
    if paragraph.tag.rsplit("}", 1)[-1] == "p":
        text = "".join(node.text or "" for node in paragraph.iter()
                       if node.tag.rsplit("}", 1)[-1] == "t")
        if text:
            print(text)
"#;

pub fn excerpt(text: &str, question: &str) -> String {
    if text.chars().count() <= 4500 {
        return text.to_owned();
    }
    let terms = question
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| {
            term.len() >= 4
                && !matches!(
                    *term,
                    "what" | "with" | "this" | "that" | "from" | "which" | "file" | "document"
                )
        })
        .map(str::to_lowercase)
        .collect::<std::collections::HashSet<_>>();
    let offsets: Vec<_> = text
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(text.len()))
        .collect();
    let mut snippets = offsets
        .iter()
        .step_by(580)
        .enumerate()
        .filter_map(|(index, &start)| {
            let end = offsets[(index * 580 + 740).min(offsets.len() - 1)];
            (end > start).then(|| {
                let chunk = &text[start..end];
                let lower = chunk.to_lowercase();
                let score = terms
                    .iter()
                    .filter(|term| lower.contains(term.as_str()))
                    .count();
                (score, chunk)
            })
        })
        .collect::<Vec<_>>();
    snippets.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    snippets
        .into_iter()
        .take(6)
        .map(|(_, chunk)| chunk)
        .collect::<Vec<_>>()
        .join("\n…\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relevant_excerpt_can_come_from_later_in_the_file() {
        let doc = format!(
            "{}\nBandwidth target: twenty megabits.\n{}",
            "Unrelated project notes. ".repeat(600),
            "Unrelated notes. ".repeat(30)
        );
        let result = excerpt(&doc, "What is the bandwidth target?");
        assert!(
            result
                .chars()
                .take(740)
                .collect::<String>()
                .contains("twenty megabits")
        );
    }
}
