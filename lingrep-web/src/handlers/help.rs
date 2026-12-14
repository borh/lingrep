use askama::Template;
use axum::{Router, extract::State, response::Html, routing::get};

use crate::state::RequestStore;

pub struct HelpExample {
    pub title: &'static str,
    pub source: &'static str,
}

pub const HELP_EXAMPLES: &[HelpExample] = &[
    HelpExample {
        title: "Token constraints",
        source: "pattern terminal := [upos=VERB & unidic.cform=終止形].",
    },
    HelpExample {
        title: "Finite values",
        source: "pattern aru := [text in {ある, 有る}].",
    },
    HelpExample {
        title: "References",
        source: "fragment AUX := [upos=AUX].\npattern verb_aux := [upos=VERB] @AUX.",
    },
    HelpExample {
        title: "Alternation and quantifiers",
        source: "pattern sequence := ([upos=NOUN] | [upos=PRON])+ [upos=VERB].",
    },
    HelpExample {
        title: "Capture comparison",
        source: "pattern repeated := (?<unit> [upos=ADV]{1,2}) same_as($unit, by=unidic.kana).",
    },
    HelpExample {
        title: "Adjacent dependents",
        source: "pattern pair := v:[upos=VERB] where $v -[obj]-> a:[], $v -[obj]-> b:[], next_word($a, $b).",
    },
    HelpExample {
        title: "Boundaries",
        source: "pattern whole_sentence := ^ [upos=VERB] $.",
    },
    HelpExample {
        title: "Regular lookaround",
        source: "pattern contextual := そう followed_by(([lemma=だ] $)).\npattern hearsay := !preceded_by([unidic.cform=連用形-一般]) そう.",
    },
    HelpExample {
        title: "Match modes",
        source: "pattern exact := [text=ない].\npattern one_of := [text in {ない, 無い}].\npattern substring := [text ~ ない].\npattern regex_search := [unidic.kana ~ /^タベ/].\npattern negated_search := [unidic.kana !~ /^タベ/].",
    },
];

#[derive(Template)]
#[template(path = "help.html")]
struct HelpPage {
    current_page: &'static str,
    frequency_view: bool,
}

pub fn routes() -> Router<RequestStore> {
    Router::new().route("/help", get(help_page))
}

async fn help_page(State(store): State<RequestStore>) -> Html<String> {
    HelpPage {
        current_page: "help",
        frequency_view: !store.frequency.is_empty(),
    }
    .render().map_or_else(|_| {
        Html(
            "<div class=\"alert alert-error\" role=\"status\">Unable to render page. Please retry.</div>"
                .to_string(),
        )
    }, Html)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};

    #[test]
    fn every_help_example_compiles_with_production_limits() {
        for example in HELP_EXAMPLES {
            compile_catalog(
                PatternSource::named("help.lx", example.source),
                CompileLimits::default(),
            )
            .unwrap_or_else(|error| panic!("{}: {error}", example.title));
        }
    }

    #[tokio::test]
    async fn help_describes_captures_adjacency_and_assertions() {
        let Html(html) = help_page(State(RequestStore::default())).await;

        for construct in [
            "preceded_by(E)",
            "!preceded_by(E)",
            "followed_by(E)",
            "!followed_by(E)",
            "name:[]",
            "next_word($a, $b)",
        ] {
            assert!(
                html.contains(construct),
                "missing {construct} from lingrep patterns help"
            );
        }
        assert!(!html.contains("Arbitrary lookaround is not supported"));
    }

    #[tokio::test]
    async fn help_examples_tag_their_japanese_source_for_the_browser() {
        let Html(html) = help_page(State(RequestStore::default())).await;

        assert!(
            html.contains("<pre lang=\"ja\"><code>"),
            "example source blocks should be tagged lang=\"ja\" (they contain Japanese)"
        );
    }
    #[tokio::test]
    async fn help_covers_the_analysis_workflow() {
        let Html(html) = help_page(State(RequestStore::default())).await;
        for term in [
            "data-analysis-help",
            "Frequencies",
            "Compare",
            "Download",
            "CLI",
        ] {
            assert!(html.contains(term), "missing {term}");
        }
    }
}
