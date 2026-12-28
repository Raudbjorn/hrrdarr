//! The order of lists sorted by title.

/// SQL for the sort form of the title in `column`: lower case, without one leading article.
///
/// `lower` folds ASCII letters only, so titles in other scripts keep their stored case.
pub(crate) fn sort_title_sql(column: &str) -> String {
    let title = format!("trim({column})");
    let articles = ["the ", "an ", "a "]
        .map(|article| {
            let length = article.len();
            // A trimmed title always has text after the article and its space.
            format!(
                "WHEN lower(substr({title},1,{length}))='{article}' THEN lower(ltrim(substr({title},{})))",
                length + 1
            )
        })
        .join(" ");
    format!("(CASE {articles} ELSE lower({title}) END)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sort_titles_ignore_one_leading_article_and_case() {
        let c = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap();
        let sql = format!(
            "SELECT {} FROM (SELECT ? AS title)",
            sort_title_sql("title")
        );
        for (title, expected) in [
            ("The Expanse", "expanse"),
            ("THE IT Crowd", "it crowd"),
            ("A Quiet Place", "quiet place"),
            ("An Education", "education"),
            ("  The   Wire ", "wire"),
            // Only one article is dropped, and only as a whole first word.
            ("The A Team", "a team"),
            ("Theodora", "theodora"),
            ("Another Round", "another round"),
            (
                "A.I. Artificial Intelligence",
                "a.i. artificial intelligence",
            ),
            ("Over the Garden Wall", "over the garden wall"),
            ("The", "the"),
            ("A", "a"),
            ("The 100", "100"),
            ("12 Monkeys", "12 monkeys"),
            ("Дом", "Дом"),
            ("千と千尋の神隠し", "千と千尋の神隠し"),
        ] {
            let row = c
                .query(&sql, [title])
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.get::<String>(0).unwrap(), expected, "{title}");
        }
    }
}
