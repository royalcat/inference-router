//! Read-only model catalog for every signed-in user.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::icon;
use topcoat::router::page;
use topcoat::view::{View, attributes, view};

use inference_api::types::Capabilities;

use crate::sessions::{oops, require};
use crate::ui::WebApp;
use crate::ui::components::{
    BadgeTone, ButtonSize, ButtonVariant, badge, button_variants, card, card_description,
    card_header, card_title, empty_state, page_header, table, table_body, table_cell, table_head,
    table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::thousands;

struct ModelRow {
    id: String,
    name: String,
    description: Option<String>,
    context_length: Option<i32>,
    max_completion_tokens: Option<i32>,
    labels: Vec<&'static str>,
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.store).await?;
    let mut models = Vec::new();
    for model in app.store.list_models().await.map_err(oops)? {
        if !model.enabled {
            continue;
        }
        let capabilities: Capabilities =
            serde_json::from_value(model.capabilities).unwrap_or_default();
        models.push(ModelRow {
            id: model.id,
            name: model.name,
            description: model.description,
            context_length: model.context_length,
            max_completion_tokens: model.max_completion_tokens,
            labels: capability_names(&capabilities),
        });
    }
    models.sort_by(|left, right| left.id.cmp(&right.id));

    Ok(view! {
        page_header(
            title: "Models",
            description: "Enabled virtual models served by this gateway. Use the model id in API requests.",
            if user.is_admin() {
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href="/routing">
                    "Manage routing"
                </a>
            }
        )

        if models.is_empty() {
            empty_state(
                icon: Some(feather::BOX),
                title: "No models available",
                description: "An administrator has not enabled any virtual models yet."
            )
        } else {
            card(
                card_header(
                    card_title("Available models")
                    card_description("Endpoint examples: POST /v1/chat/completions and POST /v1/embeddings.")
                )
                table(
                    table_header(
                        table_row(
                            table_head("Model")
                            table_head(attrs: attributes! { class="text-right" }, "Context")
                            table_head(attrs: attributes! { class="text-right" }, "Max output")
                            table_head("Capabilities")
                        )
                    )
                    table_body(
                        for model in models {
                            let model_id = model.id.clone();
                            table_row(
                                table_cell(
                                    <div class="flex flex-col gap-0.5">
                                        <div class="flex items-center gap-1.5">
                                            <span class="font-mono text-xs">(model_id.clone())</span>
                                            <button
                                                type="button"
                                                title="Copy model id"
                                                aria-label="Copy model id"
                                                data-copy=(model_id)
                                                class="inline-flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-foreground/5 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                                            >
                                                icon::icon(data: feather::COPY, attrs: attributes! { class="size-3" })
                                            </button>
                                        </div>
                                        <span class="text-xs text-muted-foreground">(model.name.clone())</span>
                                        if let Some(description) = model.description.clone() {
                                            <span class="max-w-md truncate text-xs text-muted-foreground">(description)</span>
                                        }
                                    </div>
                                )
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" },
                                    (model.context_length.map(|value| thousands(value as i64)).unwrap_or_else(|| "-".to_string()))
                                )
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" },
                                    (model.max_completion_tokens.map(|value| thousands(value as i64)).unwrap_or_else(|| "-".to_string()))
                                )
                                table_cell(
                                    if model.labels.is_empty() {
                                        <span class="text-xs text-muted-foreground">"-"</span>
                                    } else {
                                        <div class="flex max-w-md flex-wrap gap-1">
                                            for capability in &model.labels {
                                                badge(tone: BadgeTone::Outline, (capability))
                                            }
                                        </div>
                                    }
                                )
                            )
                        }
                    )
                )
            )
        }
    })
}

fn capability_names(capabilities: &Capabilities) -> Vec<&'static str> {
    let mut names = Vec::new();
    if capabilities.chat {
        names.push("chat");
    }
    if capabilities.streaming {
        names.push("streaming");
    }
    if capabilities.embeddings {
        names.push("embeddings");
    }
    if capabilities.decisions {
        names.push("decisions");
    }
    if capabilities.tools {
        names.push("tools");
    }
    if capabilities.vision {
        names.push("vision");
    }
    if capabilities.video {
        names.push("video");
    }
    if capabilities.audio {
        names.push("audio");
    }
    if capabilities.json_mode {
        names.push("JSON mode");
    }
    if capabilities.reasoning {
        names.push("reasoning");
    }
    names
}
