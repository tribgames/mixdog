//! Writing a skill's name, description and trigger into its `SKILL.md`: the keys it is given are set, everything else the author
//! wrote stays as it was, and a value is printed so that it reads back as the same text.

use mixdog_mcp::skill_frontmatter::Fields;
use mixdog_mcp::skill_frontmatter::create_document;
use mixdog_mcp::skill_frontmatter::update_document;
use mixdog_mcp::skills::parse_document;

fn fields<'a>(name: &'a str, description: &'a str, when_to_use: &'a str) -> Fields<'a> {
    Fields { name, description, when_to_use }
}

#[test]
fn a_value_that_would_read_back_as_another_type_or_spans_lines_is_written_so_it_reads_back_as_the_same_text() {
    for description in ["true", "123", "null", "has: colon", "- dash", "multi\nline text"] {
        let document = create_document(&fields("demo", description, ""), "Body").unwrap();
        let parsed = parse_document(&document).unwrap();
        assert_eq!(parsed.description, description, "{document:?}");
    }
    let quoted = create_document(&fields("demo", "true", ""), "Body").unwrap();
    assert!(quoted.contains("description: \"true\"\n"), "{quoted:?}");
}

#[test]
fn an_edit_changes_the_three_keys_and_keeps_the_rest_of_the_frontmatter_as_written() {
    let before = "---\n# the author's note\nname: old-name\nowner: team-a  # who to ask\ndescription: \"Old text\"\n---\n\nOld body\n";
    let after = update_document(before, &fields("new-name", "New text", "use it"), "New body").unwrap();
    assert_eq!(
        after,
        "---\n# the author's note\nname: new-name\nowner: team-a  # who to ask\ndescription: \"New text\"\nwhen_to_use: use it\n---\n\nNew body\n"
    );
}
