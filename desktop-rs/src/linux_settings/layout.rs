//! The window as GtkBuilder XML. Helpers keep every row labelled for screen
//! readers and laid out the same way.

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn label(id: &str, text: &str, class: &str) -> String {
    format!(
        r#"<object class="GtkLabel" id="{id}"><property name="label">{}</property>
        <property name="xalign">0</property><property name="wrap">1</property>
        <property name="natural-wrap-mode">none</property>
        <style><class name="{class}"/></style></object>"#,
        escape(text)
    )
}

fn child(object: &str) -> String {
    format!("<child>{object}</child>")
}

/// A title and explanation on the left and one control on the right.
fn row(id: &str, title: &str, hint: &str, class: &str, control: &str) -> String {
    format!(
        r#"<child><object class="GtkBox"><property name="spacing">18</property>
        <child><object class="GtkBox"><property name="orientation">vertical</property>
            <property name="spacing">2</property><property name="hexpand">1</property>
            <property name="valign">center</property>{}{}</object></child>
        <child><object class="{class}" id="{id}"><property name="valign">center</property>
            <accessibility><relation name="labelled-by">{id}-title</relation>
            <relation name="described-by">{id}-hint</relation></accessibility>
            {control}</object></child></object></child>"#,
        child(&label(&format!("{id}-title"), title, "title")),
        child(&label(&format!("{id}-hint"), hint, "dim-label")),
    )
}

fn switch(id: &str, title: &str, hint: &str) -> String {
    row(id, title, hint, "GtkSwitch", "")
}

fn choice(id: &str, title: &str, hint: &str, options: &[&str]) -> String {
    let items: String = options
        .iter()
        .map(|option| format!("<item>{}</item>", escape(option)))
        .collect();
    row(
        id,
        title,
        hint,
        "GtkDropDown",
        &format!(
            r#"<property name="model"><object class="GtkStringList" id="{id}-list">
            <items>{items}</items></object></property>"#
        ),
    )
}

fn button(id: &str, text: &str, more: &str) -> String {
    format!(
        r#"<child><object class="GtkButton" id="{id}"><property name="label">{}</property>
        <property name="use-underline">1</property>
        <property name="valign">center</property>{more}</object></child>"#,
        escape(text)
    )
}

fn section(title: &str, rows: &str) -> String {
    format!(
        r#"<child><object class="GtkBox"><property name="orientation">vertical</property>
        <property name="spacing">14</property>
        <child><object class="GtkLabel"><property name="label">{}</property>
            <property name="xalign">0</property><property name="accessible-role">heading</property>
            <style><class name="title-4"/></style></object></child>{rows}</object></child>"#,
        escape(title)
    )
}

fn editor(id: &str, title: &str, hint: &str) -> String {
    let error = format!("{id}-error");
    section(
        title,
        &format!(
            r#"{}<child><object class="GtkScrolledWindow">
            <property name="min-content-height">120</property><property name="has-frame">1</property>
            <child><object class="GtkTextView" id="{id}"><property name="monospace">1</property>
                <property name="accepts-tab">0</property>
                <property name="left-margin">8</property><property name="right-margin">8</property>
                <property name="top-margin">8</property><property name="bottom-margin">8</property>
                <property name="buffer"><object class="GtkTextBuffer" id="{id}-text"/></property>
                <accessibility><property name="label">{}</property>
                <relation name="described-by">{id}-hint</relation></accessibility>
            </object></child></object></child>{}"#,
            child(&label(&format!("{id}-hint"), hint, "dim-label")),
            escape(title),
            child(&label(&error, "", "error")),
        ),
    )
}

fn model(id: &str, title: &str, hint: &str, group: &str) -> String {
    format!(
        r#"<child><object class="GtkBox"><property name="spacing">18</property>
        <child><object class="GtkBox"><property name="orientation">vertical</property>
            <property name="spacing">2</property><property name="hexpand">1</property>
            <child><object class="GtkCheckButton" id="{id}"><property name="label">{}</property>{group}
            <accessibility><relation name="described-by">{id}-hint</relation></accessibility>
            </object></child>{}
            <child><object class="GtkProgressBar" id="{id}-progress"><property name="visible">0</property>
            <accessibility><property name="label">Download progress</property></accessibility>
            </object></child></object></child>{}</object></child>"#,
        escape(title),
        child(&label(&format!("{id}-hint"), hint, "dim-label")),
        button(&format!("{id}-download"), "Download", ""),
    )
}

fn page(name: &str, title: &str, sections: &str) -> String {
    format!(
        r#"<child><object class="GtkStackPage"><property name="name">{name}</property>
        <property name="title">{}</property><property name="child">
        <object class="GtkScrolledWindow"><property name="hscrollbar-policy">never</property>
        <child><object class="GtkBox"><property name="orientation">vertical</property>
            <property name="spacing">28</property>
            <property name="margin-start">28</property><property name="margin-end">28</property>
            <property name="margin-top">24</property><property name="margin-bottom">24</property>
            {sections}</object></child></object></property></object></child>"#,
        escape(title)
    )
}

pub fn window() -> String {
    let shortcut = row(
        "shortcut",
        "Shortcut",
        "",
        "GtkButton",
        r#"<property name="label">_Change…</property><property name="use-underline">1</property>"#,
    );
    let meter = format!(
        r#"<child><object class="GtkBox"><property name="spacing">12</property>{}
        <child><object class="GtkLevelBar" id="level"><property name="hexpand">1</property>
            <property name="valign">center</property>
            <accessibility><property name="label">Microphone level</property></accessibility>
        </object></child></object></child>{}"#,
        button("test", "_Test microphone", ""),
        child(&label(
            "test-hint",
            "Checks the input above for up to 10 seconds. Nothing is kept",
            "dim-label"
        )),
    );
    let dictation = page(
        "dictation",
        "Dictation",
        &[
            section(
                "Shortcut",
                &(shortcut
                    + &choice(
                        "mode",
                        "How it works",
                        "On KDE, Ctrl+Super can only be tapped",
                        &[
                            "Hold, or tap to lock",
                            "Hold only",
                            "Press to start and stop",
                        ],
                    )),
            ),
            section(
                "Microphone",
                &(choice(
                    "microphone",
                    "Input",
                    "System default follows your desktop",
                    &["System default"],
                ) + &meter),
            ),
            section(
                "On this computer",
                &(switch(
                    "indicator",
                    "Show the recording indicator",
                    "A live microphone level. It never shows your words",
                ) + &switch(
                    "startup",
                    "Start when I sign in",
                    "Opens in the system tray, without this window",
                )),
            ),
        ]
        .concat(),
    );
    let words = page(
        "words",
        "Words",
        &[
            section(
                "Cleanup",
                &(switch(
                    "cleanup",
                    "Clean up dictated text",
                    "Punctuation, capitals, vocabulary and snippets",
                ) + &switch("fillers", "Remove filler words", "Such as um, uh and hmm")
                    + &switch(
                        "corrections",
                        "Follow spoken corrections",
                        "Such as “no wait” and “I mean”",
                    )
                    + &choice(
                        "format",
                        "Output style",
                        "Markdown keeps headings and lists",
                        &["Prose", "Markdown"],
                    )),
            ),
            editor(
                "vocabulary",
                "Vocabulary",
                "One per line: spoken = written. For example: utter leaf = Utterleaf",
            ),
            editor(
                "snippets",
                "Snippets",
                "Say “snippet” and the trigger. One per line: trigger = expansion, with \\n for a new line",
            ),
        ]
        .concat(),
    );
    let speech = page(
        "speech",
        "Speech model",
        &section(
            "Speech model",
            &[
                child(&label(
                    "speech-note",
                    "Speech is recognized on this computer. A download comes from Hugging Face \
                     when you ask for it, and is checked before use.",
                    "dim-label",
                )),
                model("v2", "Parakeet v2, English", "", ""),
                model(
                    "v3",
                    "Parakeet v3, 25 European languages",
                    "",
                    r#"<property name="group">v2</property>"#,
                ),
            ]
            .concat(),
        ),
    );
    let save = r#"<style><class name="suggested-action"/></style>
        <child><object class="GtkShortcutController"><property name="scope">managed</property>
        <child><object class="GtkShortcut"><property name="trigger">&lt;Control&gt;s</property>
        <property name="action">activate</property></object></child></object></child>"#;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><interface>
        <object class="GtkWindow" id="window"><property name="title">Utterleaf settings</property>
        <property name="icon-name">audio-input-microphone</property>
        <property name="default-width">760</property><property name="default-height">640</property>
        <child><object class="GtkBox"><property name="orientation">vertical</property>
        <child><object class="GtkBox"><property name="vexpand">1</property>
            <child><object class="GtkStackSidebar"><property name="stack">pages</property>
                <property name="width-request">170</property></object></child>
            <child><object class="GtkStack" id="pages"><property name="hexpand">1</property>
                {dictation}{words}{speech}</object></child></object></child>
        <child><object class="GtkSeparator"/></child>
        <child><object class="GtkBox"><property name="spacing">10</property>
            <property name="margin-start">16</property><property name="margin-end">16</property>
            <property name="margin-top">12</property><property name="margin-bottom">12</property>
            {}<child><object class="GtkLabel" id="status"><property name="hexpand">1</property>
                <property name="xalign">0</property><property name="wrap">1</property>
                <property name="accessible-role">status</property></object></child>
            {}{}</object></child>
        </object></child></object></interface>"#,
        button("reset", "_Reset to defaults", ""),
        button(
            "discard",
            "_Discard",
            r#"<property name="visible">0</property>"#
        ),
        button("save", "_Save", save),
    )
}
