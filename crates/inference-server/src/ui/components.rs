//! Shared building blocks for the web UI.
//!
//! Everything is `pub` so pages in sibling modules can invoke components via
//! `components::name(...)`. The generated component function must be public
//! for cross-module use.

use topcoat::Result;
use topcoat::context::Cx;
use topcoat::icon::{self, IconData};
use topcoat::view::{
    Attributes, Child, Class, StaticClass, View, attributes, class, component, view,
};

use crate::ui::icons::feather;

/// The visual style of a [`button`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    /// The primary-filled button for the main action.
    #[default]
    Primary,
    /// A muted, tinted fill for secondary actions.
    Secondary,
    /// A hairline-bordered button on the page background.
    Outline,
    /// No fill until hovered, for toolbars and inline actions.
    Ghost,
    /// A destructive-filled button for actions such as revoking credentials.
    Destructive,
}

impl ButtonVariant {
    fn classes(self) -> StaticClass {
        match self {
            Self::Primary => class!(
                "border-transparent bg-primary text-primary-foreground",
                "hover:bg-primary/90 active:bg-primary/80",
            ),
            Self::Secondary => class!(
                "border-transparent bg-foreground/5 text-foreground",
                "hover:bg-foreground/10 active:bg-foreground/15",
            ),
            Self::Outline => class!(
                "border-border bg-transparent text-foreground hover:bg-foreground/5",
                "active:bg-foreground/10",
            ),
            Self::Ghost => class!(
                "border-transparent text-foreground hover:bg-foreground/5 active:bg-foreground/10",
            ),
            Self::Destructive => class!(
                "border-transparent bg-destructive text-destructive-foreground",
                "hover:bg-destructive/90 active:bg-destructive/80",
            ),
        }
    }
}

/// The size of a [`button`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonSize {
    /// A compact button.
    Sm,
    /// The standard button size.
    #[default]
    Md,
    /// A prominent button.
    Lg,
    /// A square button sized for a single icon.
    Icon,
}

impl ButtonSize {
    fn classes(self) -> StaticClass {
        match self {
            Self::Sm => class!("h-8 gap-1.5 rounded-md px-3"),
            Self::Md => class!("h-9 gap-2 rounded-lg px-4"),
            Self::Lg => class!("h-10 gap-2 rounded-lg px-5"),
            Self::Icon => class!("size-9 rounded-lg"),
        }
    }
}

const BUTTON_BASE: StaticClass = class!(
    "inline-flex shrink-0 items-center justify-center border",
    "text-sm font-medium whitespace-nowrap transition-colors outline-none select-none",
    "focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
    "focus-visible:ring-offset-background disabled:pointer-events-none disabled:opacity-50",
);

/// Builds the full class list for a button-shaped element that is not a
/// `<button>`, such as a link.
#[must_use]
pub fn button_variants(
    variant: ButtonVariant,
    size: ButtonSize,
) -> Class<(StaticClass, StaticClass, StaticClass)> {
    class!(BUTTON_BASE, variant.classes(), size.classes())
}

/// A styled button.
#[component]
pub async fn button(
    cx: &Cx,
    #[default] variant: ButtonVariant,
    #[default] size: ButtonSize,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <button
            class=(class!(
                BUTTON_BASE,
                variant.classes(),
                size.classes(),
                attrs.remove("class"),
            ))
            (attrs)
        >
            (child)
        </button>
    })
}

/// The semantic tone of a [`badge`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeTone {
    /// A muted, tinted fill for neutral metadata.
    #[default]
    Neutral,
    /// A hairline-bordered badge on the page background.
    Outline,
    /// A green tone for healthy rows and successful runs.
    Success,
    /// An amber tone for warnings and limits.
    Warning,
    /// A red tone for failures and revoked credentials.
    Error,
    /// A blue tone for informational states.
    Info,
}

impl BadgeTone {
    fn classes(self) -> StaticClass {
        match self {
            Self::Neutral => class!("border-transparent bg-foreground/5 text-foreground"),
            Self::Outline => class!("border-border text-muted-foreground"),
            Self::Success => {
                class!(
                    "border-transparent bg-emerald-500/10 text-emerald-600 dark:text-emerald-400"
                )
            }
            Self::Warning => {
                class!("border-transparent bg-amber-500/10 text-amber-600 dark:text-amber-400")
            }
            Self::Error => class!("border-transparent bg-destructive/10 text-destructive"),
            Self::Info => class!("border-transparent bg-sky-500/10 text-sky-600 dark:text-sky-400"),
        }
    }
}

const BADGE_BASE: StaticClass = class!(
    "inline-flex w-fit shrink-0 items-center justify-center gap-1 rounded-md",
    "border px-2 py-0.5 text-xs font-medium whitespace-nowrap",
);

/// Builds the full class list for a badge-shaped element that is not a
/// `<span>`, such as a link.
#[must_use]
pub fn badge_variants(tone: BadgeTone) -> Class<(StaticClass, StaticClass)> {
    class!(BADGE_BASE, tone.classes())
}

/// A small label for a status or count.
#[component]
pub async fn badge(
    cx: &Cx,
    #[default] tone: BadgeTone,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <span class=(class!(BADGE_BASE, tone.classes(), attrs.remove("class"))) (attrs)>
            (child)
        </span>
    })
}

/// The tone for an HTTP status code.
#[must_use]
pub fn http_status_tone(status: i32) -> BadgeTone {
    if (200..300).contains(&status) {
        BadgeTone::Success
    } else if (400..500).contains(&status) {
        BadgeTone::Warning
    } else if status >= 500 {
        BadgeTone::Error
    } else {
        BadgeTone::Info
    }
}

/// The tone for a batch or token lifecycle status.
#[must_use]
pub fn run_status_tone(status: &str) -> BadgeTone {
    match status {
        "completed" | "active" | "succeeded" | "enabled" => BadgeTone::Success,
        "in_progress" | "validating" | "finalizing" | "cancelling" => BadgeTone::Info,
        "failed" | "cancelled" | "expired" | "revoked" => BadgeTone::Error,
        "disabled" | "queued" => BadgeTone::Neutral,
        _ => BadgeTone::Neutral,
    }
}

const CARD: StaticClass = class!(
    "flex flex-col gap-5 rounded-xl border border-border bg-card py-6",
    "text-card-foreground shadow-sm",
    "has-[>[data-slot=table]:first-child]:overflow-hidden",
    "has-[>[data-slot=table]:first-child]:pt-0",
    "has-[>[data-slot=table]:last-child]:overflow-hidden",
    "has-[>[data-slot=table]:last-child]:pb-0",
);

/// A bordered panel that groups related content.
#[component]
pub async fn card(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! { <div class=(class!(CARD, attrs.remove("class"))) (attrs)>(child)</div> })
}

/// The opening section of a [`card`].
#[component]
pub async fn card_header(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <div class=(class!("flex flex-col gap-1.5 px-6", attrs.remove("class"))) (attrs)>
            (child)
        </div>
    })
}

/// The heading of a [`card`].
#[component]
pub async fn card_title(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <h3 class=(class!("text-base leading-none font-semibold", attrs.remove("class"))) (attrs)>
            (child)
        </h3>
    })
}

/// The supporting text under a [`card_title`].
#[component]
pub async fn card_description(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <p class=(class!("text-sm text-muted-foreground", attrs.remove("class"))) (attrs)>
            (child)
        </p>
    })
}

/// The main body of a [`card`].
#[component]
pub async fn card_content(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! { <div class=(class!("px-6", attrs.remove("class"))) (attrs)>(child)</div> })
}

/// The closing section of a [`card`], a horizontal row for actions.
#[component]
pub async fn card_footer(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <div class=(class!("flex items-center gap-2 px-6", attrs.remove("class"))) (attrs)>
            (child)
        </div>
    })
}

/// Page title block with an optional description and an actions slot.
#[component]
pub async fn page_header(
    cx: &Cx,
    #[into] title: String,
    #[default]
    #[into]
    description: String,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <div class="mb-6 flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
            <div class="min-w-0">
                <h1 class="text-2xl font-semibold tracking-tight">(title)</h1>
                if !description.is_empty() {
                    <p class="mt-1 max-w-2xl text-sm text-muted-foreground">(description)</p>
                }
            </div>
            <div class="flex shrink-0 flex-wrap items-center gap-2">(child)</div>
        </div>
    })
}

/// Dashboard stat tile: label, big value, optional hint and icon.
#[component]
pub async fn stat_card(
    cx: &Cx,
    #[into] label: String,
    #[into] value: String,
    #[default]
    #[into]
    icon: Option<IconData>,
    #[default]
    #[into]
    hint: String,
    #[default("text-muted-foreground".to_string())]
    #[into]
    icon_class: String,
) -> Result<impl View> {
    Ok(view! {
        card(
            attrs: attributes! { class="px-6" },
            <div class="flex items-start justify-between gap-3">
                <div class="min-w-0">
                    <p class="text-sm text-muted-foreground">(label)</p>
                    <p class="mt-2 text-2xl font-semibold tracking-tight tabular-nums">(value)</p>
                    if !hint.is_empty() {
                        <p class="mt-1 text-xs text-muted-foreground">(hint)</p>
                    }
                </div>
                if let Some(icon_data) = icon {
                    <span class="flex size-9 shrink-0 items-center justify-center rounded-lg bg-foreground/5">
                        icon::icon(
                            data: icon_data,
                            attrs: attributes! { class=(class!("size-4", icon_class)) }
                        )
                    </span>
                }
            </div>
        )
    })
}

/// Empty-state card with an optional icon and a call-to-action slot.
#[component]
pub async fn empty_state(
    cx: &Cx,
    #[default]
    #[into]
    icon: Option<IconData>,
    #[into] title: String,
    #[into] description: String,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        card(
            attrs: attributes! { class="border-dashed px-6" },
            <div class="flex flex-col items-center justify-center py-14 text-center">
                if let Some(icon_data) = icon {
                    <span class="mb-3 flex size-10 items-center justify-center rounded-full bg-foreground/5">
                        icon::icon(
                            data: icon_data,
                            attrs: attributes! { class="size-5 text-muted-foreground/70" }
                        )
                    </span>
                }
                <h3 class="text-lg font-medium">(title)</h3>
                <p class="mt-1 max-w-sm text-sm text-muted-foreground">(description)</p>
                <div class="mt-4">(child)</div>
            </div>
        )
    })
}

/// Branded error panel used by the shell's error boundary.
#[component]
pub async fn error_card(
    cx: &Cx,
    status: u16,
    #[into] title: String,
    #[into] message: String,
) -> Result<impl View> {
    Ok(view! {
        <section class="mx-auto flex max-w-lg flex-col items-center py-16 text-center">
            <span class="flex size-11 items-center justify-center rounded-xl bg-destructive/10 text-destructive">
                icon::icon(data: feather::ALERT_TRIANGLE, attrs: attributes! { class="size-5" })
            </span>
            <p class="mt-4 font-mono text-xs text-muted-foreground">(format!("Error {status}"))</p>
            <h1 class="mt-1 text-2xl font-semibold tracking-tight">(title)</h1>
            <p class="mt-2 max-w-md text-sm text-muted-foreground">(message)</p>
            <a
                class=(class!(button_variants(ButtonVariant::Outline, ButtonSize::Sm), "mt-6"))
                href="/"
            >
                "Back to dashboard"
            </a>
        </section>
    })
}

/// A native modal dialog with a header, close button and scrollable body.
///
/// Open it with a `data-open="<id>"` trigger. `auto_open` re-opens the dialog
/// after a form rewrite, for example when a create handler reports an error.
#[component]
pub async fn modal(
    cx: &Cx,
    #[into] id: String,
    #[into] title: String,
    #[default]
    #[into]
    description: String,
    auto_open: bool,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    let title_id = format!("{id}-title");
    Ok(view! {
        <dialog
            id=(id)
            class="dialog"
            aria-labelledby=(title_id.clone())
            data-dialog-auto-open=(auto_open.then_some("true"))
        >
            <div class="flex items-start justify-between gap-4 border-b border-border px-6 py-4">
                <div class="min-w-0">
                    <h2 id=(title_id) class="text-base font-semibold leading-none">(title)</h2>
                    if !description.is_empty() {
                        <p class="mt-1.5 text-sm text-muted-foreground">(description)</p>
                    }
                </div>
                <button
                    type="button"
                    data-dialog-close="true"
                    aria-label="Close"
                    class="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-foreground/5 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                >
                    icon::icon(data: feather::X, attrs: attributes! { class="size-4" })
                </button>
            </div>
            <div class="max-h-[calc(100vh-10rem)] overflow-y-auto px-6 py-6">(child)</div>
        </dialog>
    })
}

/// A thin progress bar.
#[component]
pub async fn progress(cx: &Cx, value: i64, max: i64) -> Result<impl View> {
    let percent = if max > 0 {
        (value.clamp(0, max) * 100 / max).clamp(0, 100)
    } else {
        0
    };
    Ok(view! {
        <div
            class="h-1.5 w-full overflow-hidden rounded-full bg-foreground/10"
            role="progressbar"
            aria-valuemin="0"
            aria-valuemax=(max)
            aria-valuenow=(value.clamp(0, max))
        >
            <div
                class="h-full rounded-full bg-primary transition-[width] duration-300"
                style=(format!("width: {percent}%"))
            ></div>
        </div>
    })
}

/// A table inside a horizontally scrollable container.
#[component]
pub async fn table(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <div data-slot="table" class="w-full overflow-x-auto">
            <table
                class=(class!(
                    "w-full caption-bottom border-collapse border-border text-sm",
                    "[:not(:first-child)>&]:border-t [:not(:last-child)>&]:border-b",
                    attrs.remove("class"),
                ))
                (attrs)
            >
                (child)
            </table>
        </div>
    })
}

/// The heading section of a [`table`].
#[component]
pub async fn table_header(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <thead
            class=(class!("bg-foreground/5 [&_tr]:border-b", attrs.remove("class")))
            (attrs)
        >
            (child)
        </thead>
    })
}

/// The body of a table, containing data rows.
#[component]
pub async fn table_body(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <tbody class=(class!("[&_tr:last-child]:border-0", attrs.remove("class"))) (attrs)>
            (child)
        </tbody>
    })
}

/// A table row with a separator and hover styling.
#[component]
pub async fn table_row(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <tr
            class=(class!(
                "border-b border-border transition-colors hover:bg-foreground/5",
                attrs.remove("class"),
            ))
            (attrs)
        >
            (child)
        </tr>
    })
}

/// A column header in a [`table_header`]'s row.
#[component]
pub async fn table_head(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <th
            class=(class!(
                "p-3 text-left align-middle font-medium whitespace-nowrap text-muted-foreground",
                "first:pl-6 last:pr-6",
                attrs.remove("class"),
            ))
            (attrs)
        >
            (child)
        </th>
    })
}

/// One cell of a [`table_row`].
#[component]
pub async fn table_cell(
    cx: &Cx,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <td
            class=(class!(
                "p-3 align-middle whitespace-nowrap first:pl-6 last:pr-6",
                attrs.remove("class"),
            ))
            (attrs)
        >
            (child)
        </td>
    })
}
