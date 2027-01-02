//! English copy and its stable DevTerms message keys.

use crate::models::AgentPhase;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    DevTerms,
    #[default]
    #[serde(other)]
    English,
}

// Static labels select a compiled string without allocating. Keys are independent
// of English wording, Rust names, and GPUI control IDs.
macro_rules! term {
    ($language:expr, $key:literal, $english:literal $(,)?) => {
        match $language {
            $crate::app_text::Language::English => $english,
            $crate::app_text::Language::DevTerms => concat!("⟦", $key, "⟧"),
        }
    };
}
pub(crate) use term;

// Keep live arguments readable in DevTerms (paths, counts and provider errors,
// for example) while identifying each named placeholder.
macro_rules! phrase {
    ($language:expr, $key:literal, $english:literal, $($arg:ident),+ $(,)?) => {
        match $language {
            Language::English => format!($english, $($arg = $arg),+),
            Language::DevTerms => format!(
                concat!("⟦", $key, $(" · {{", stringify!($arg), "}}={", stringify!($arg), "}",)+ "⟧"),
                $($arg = $arg),+
            ),
        }
    };
}

macro_rules! labels {
    ($($name:ident => $key:literal, $english:literal;)*) => {
        impl Language {
            $(pub fn $name(self) -> &'static str { term!(self, $key, $english) })*
        }
    };
}

labels! {
    profile_locked => "profile.locked", "Another instance of Utter Harness is already using this profile. Close it and try again.";
    profile_access_denied => "profile.access_denied", "Utter does not have permission to access this profile folder. Check folder and process permissions, or set UTTER_STATE_DIR to a writable folder.";
    profile_open_failed => "profile.open_failed", "Utter could not open this profile folder. Check the path and disk access, or set UTTER_STATE_DIR to another folder.";
    retry_answer => "retry.answer", "Retry";
    continue_answer => "chat.continue_answer", "Continue";
    answer_interrupted => "answer.interrupted", "Answer interrupted.";
    import_chats_changed => "import.chats_changed", "Chats changed during backup. Nothing imported. Try again when replies have finished.";
    toast_compact_no_savings => "toast.compact_no_savings", "The summary would not save space. Chat context is unchanged.";
    book_index_failed => "book.index_failed", "Indexing failed. Retry in Book Index.";
    unreadable_chat => "unreadable.chat", "Some chats could not be read. Their files were preserved.";
    response_too_large => "response.too_large", "The response exceeded the 32 MiB streaming limit.";
    request_too_large => "request.too_large", "The request exceeded the 48 MiB safety limit. Remove large images or attachments and try again.";
    attachment_image_limit => "attachment.image_limit", "Images exceed the 24 MiB aggregate limit. Smaller images were kept; remove some and try again.";
    book_images_omitted => "book.images_omitted", "Book Study includes document text but omits image payloads in this turn.";
    credentials_unavailable => "credentials.unavailable", "Saved keys could not be read. Key changes cannot be saved until you restart and restore access.";
    save_failed => "save.failed", "Could not save changes. Check disk space and folder access.";
    reenter_key => "reenter.key", "Provider changed. Re-enter its key to authorize this address.";
    new_chat => "chat.new", "New chat";
    search_chats_placeholder => "sidebar.search", "Search chats…";
    search_chats => "sidebar.search_open", "Search chats";
    close_search => "sidebar.search_close", "Close search";
    clear_search => "sidebar.search_clear", "Clear search";
    collapse_sidebar => "sidebar.collapse", "Collapse sidebar";
    expand_sidebar => "sidebar.expand", "Expand sidebar";
    switch_light => "theme.switch_light", "Switch to light theme";
    switch_dark => "theme.switch_dark", "Switch to dark theme";
    rename_chat => "chat.rename", "Rename chat";
    delete_chat => "chat.delete", "Delete chat";
    close_tab => "tab.close", "Close tab";
    tab_menu_close => "tab.menu.close", "Close tab";
    tab_menu_close_others => "tab.menu.close_others", "Close other tabs";
    tab_menu_close_all => "tab.menu.close_all", "Close all tabs";
    tab_menu_close_right => "tab.menu.close_right", "Close right";
    tab_menu_close_left => "tab.menu.close_left", "Close left";
    tab_menu_pin => "tab.menu.pin", "Pin tab";
    tab_menu_unpin => "tab.menu.unpin", "Unpin tab";
    tab_menu_markdown_preview => "tab.menu.markdown_preview", "Open Markdown preview";
    tab_menu_reveal_explorer => "tab.menu.reveal_explorer", "Reveal in file explorer";
    tab_menu_open_terminal => "tab.menu.open_terminal", "Open in terminal";
    tray_open_app => "tray.open_app", "Open Utter Harness";
    tray_hide_to_tray => "tray.hide_to_tray", "Hide to tray";
    tray_quick_composer => "tray.quick_composer", "Quick composer";
    tray_quit => "tray.quit", "Quit";
    settings_group_desktop_tray => "settings.group.desktop_tray", "Desktop & Tray";
    settings_minimize_to_tray => "settings.minimize_to_tray", "Minimize to tray";
    settings_minimize_to_tray_desc => "settings.minimize_to_tray_desc", "Closing the window keeps Utter running quietly in the tray with animations stopped. Use Ctrl+Q (or Quit in the tray menu) to exit.";
    settings_minimize_to_tray_desc_macos => "settings.minimize_to_tray_desc_macos", "Closing the window hides Utter in the background with animations stopped. Reopen it from the Dock or press ⌘Q to quit.";
    settings_minimize_to_tray_unavailable => "settings.minimize_to_tray_unavailable", "System tray integration is not available on this platform yet. Closing the window exits the app.";
    settings_quick_overlay => "settings.quick_overlay", "Quick composer overlay";
    settings_quick_overlay_desc => "settings.quick_overlay_desc", "Register a global shortcut to toggle a compact always-on-top composer from anywhere. Disabled by default.";
    settings_quick_overlay_unavailable => "settings.quick_overlay_unavailable", "Global shortcuts are not available on this platform yet. You can still open the quick composer below.";
    settings_quick_overlay_hotkey => "settings.quick_overlay_hotkey", "Global shortcut";
    settings_quick_overlay_hotkey_desc => "settings.quick_overlay_hotkey_desc", "Pick a preset or record your own chord with Ctrl, Alt, or Super/Cmd.";
    settings_quick_overlay_record => "settings.quick_overlay_record", "Record";
    settings_quick_overlay_recording => "settings.quick_overlay_recording", "Press keys…";
    settings_quick_overlay_open_now => "settings.quick_overlay_open_now", "Open now";
    settings_quick_overlay_active => "settings.quick_overlay_active", "Registered";
    settings_quick_overlay_pending => "settings.quick_overlay_pending", "Registering…";
    settings_quick_overlay_need_mod => "settings.quick_overlay_need_mod", "Include Ctrl, Alt, or Super/Cmd with a key (Esc cancels).";
    shortcut_quit_app => "shortcut.quit_app", "Quit";
    shortcut_quick_overlay => "shortcut.quick_overlay", "Quick composer overlay";
    shortcut_off => "shortcut.off", "Off";
    quick_overlay_title => "quick_overlay.title", "Quick composer";
    quick_overlay_placeholder => "quick_overlay.placeholder", "Ask Utter anything…";
    quick_overlay_new_chat => "quick_overlay.new_chat", "New chat";
    quick_overlay_current_chat => "quick_overlay.current_chat", "Current chat";
    quick_overlay_open_main => "quick_overlay.open_main", "Open main window";
    quick_overlay_close => "quick_overlay.close", "Close quick composer";
    quick_overlay_send => "quick_overlay.send", "Send";
    quick_overlay_esc_hint => "quick_overlay.esc_hint", "Esc to hide";
    quick_overlay_open_failed => "quick_overlay.open_failed", "Could not open Quick Composer.";
    quick_overlay_blocked => "quick_overlay.blocked", "Finish the current action in the main window first.";
    quick_overlay_busy => "quick_overlay.busy", "Wait for the reply or choose New chat.";
    quick_overlay_target_changed => "quick_overlay.target_changed", "Chat changed. Choose a destination again.";
    quick_overlay_draft => "quick_overlay.draft", "Clear the main draft before running a command.";
    close_panel => "panel.close", "Close panel";
    recent => "recent", "Recent";
    no_conversations => "no.conversations", "No conversations yet.";
    no_matching_conversations => "no.matching_conversations", "No matching conversations.";
    status_ready => "status.ready", "Ready";
    status_stopped => "status.stopped", "Stopped";
    status_generating => "status.generating", "Generating…";
    provider_key_missing => "provider.key_missing", "Set the provider API key in Settings or in .env.";
    provider_model_missing => "provider.model_missing", "No chat model available. Refresh Models in Settings or set MODEL in .env.";
    model_output_limit => "model.output_limit", "Max output";
    model_rates => "model.rates", "USD per 1M tokens (input / output)";
    model_catalog_date => "model.catalog_date", "Offline catalog";
    model_no_selection => "model.no_selection", "No model selected";
    model_modal_title => "model.modal.title", "Model";
    model_modal_thinking_effort => "model.modal.thinking_effort", "Thinking effort";
    model_modal_search_placeholder => "model.modal.search_placeholder", "Search models or providers…";
    model_modal_all_providers => "model.modal.all_providers", "All";
    model_modal_manage_providers => "model.modal.manage_providers", "Providers";
    model_modal_no_providers => "model.modal.no_providers", "No providers connected yet.";
    model_modal_no_providers_hint => "model.modal.no_providers_hint", "Sign in with ChatGPT, connect an OpenAI-compatible API key, or enable a local runtime.";
    model_modal_connect_provider => "model.modal.connect_provider", "Connect provider";
    model_modal_no_matches => "model.modal.no_matches", "No matching models.";
    model_modal_clear_search => "model.modal.clear_search", "Clear search";
    model_modal_no_listed => "model.modal.no_listed", "No models listed yet.";
    model_modal_loading => "model.modal.loading", "Loading…";
    model_modal_custom_badge => "model.modal.custom_badge", "Custom";
    provider_disconnect => "provider.disconnect", "Disconnect";
    provider_env_only_badge => "provider.env_only_badge", "From .env";
    provider_env_only_notice => "provider.env_only_notice", "This API key comes from .env or environment variables and can’t be removed here.";
    provider_disconnect_active_prompt => "provider.disconnect_active_prompt", "Disconnect this connection and remove its saved key from this device?";
    chatgpt_sign_in_required => "chatgpt.sign_in_required", "Sign in with ChatGPT or switch to an API key in Settings → Providers.";
    chatgpt_plan_limit => "chatgpt.plan_limit", "ChatGPT usage limit reached. Try again later, manage usage in ChatGPT settings, or switch to an API key.";
    chatgpt_not_eligible => "chatgpt.not_eligible", "Your ChatGPT account is not eligible for the Codex subscription, or access was revoked. Re-sign in or switch to an API key in Settings → Providers.";
    chatgpt_mode => "provider.mode.chatgpt", "ChatGPT plan";
    local_mode => "provider.mode.local", "Local";
    local_description => "provider.local.description", "Use models on this computer without an API key.";
    local_checking => "provider.local.checking", "Looking for local models…";
    local_ollama_offline => "provider.local.ollama_offline", "Start Ollama on port 11434, then refresh.";
    local_llama_offline => "provider.local.llama_offline", "Start llama-server on port 8080, then refresh.";
    local_context_pending => "provider.local.context_pending", "Context available after loading";
    local_empty => "provider.local.empty", "No chat models found. Install or load a model, then refresh.";
    api_key_mode => "provider.mode.api_key", "API Key";
    provider_connection => "provider.connection", "Connection";
    chatgpt_sign_in_btn => "chatgpt.sign_in", "Sign in with ChatGPT";
    chatgpt_signing_in => "chatgpt.signing_in", "Waiting for sign-in in your browser…";
    chatgpt_sign_out_btn => "chatgpt.sign_out", "Sign out";
    chatgpt_connected => "chatgpt.connected", "Connected with ChatGPT plan";
    chatgpt_plan_hint => "chatgpt.plan_hint", "Uses your ChatGPT Plus or Pro Codex subscription directly — no API key needed. Tokens stay encrypted on this computer.";
    chatgpt_not_signed_in => "chatgpt.not_signed_in", "Not signed in yet. You can connect now or later in Settings.";
    chatgpt_toast_signed_in => "chatgpt.toast.signed_in", "Signed in with ChatGPT.";
    chatgpt_toast_signed_out => "chatgpt.toast.signed_out", "Signed out of ChatGPT.";
    chatgpt_open_browser_again => "chatgpt.open_browser", "Open browser";
    provider_presets => "provider.presets", "Presets";
    provider_api_key_note => "provider.api_key_note", "ChatGPT sign-in is separate. For GitHub Copilot, use a user token from an OAuth app you register.";
    provider_preset_hint => "provider.preset_hint", "Choose a preset to switch to a saved connection or add a new one. Each keeps its own key and model.";
    provider_active => "provider.active", "Default";
    provider_edit_default => "provider.edit_default", "Set as default to edit";
    provider_subscriptions => "provider.subscriptions", "Provider subscriptions";
    provider_subscription_hint => "provider.subscription_hint", "Signing in or opening a plan in the API key editor sets it as the default for new chats.";
    provider_copilot_hint => "provider.copilot_hint", "Use a user token from a GitHub OAuth app you register.";
    provider_go_hint => "provider.go_hint", "Use an API key from your OpenCode Go subscription.";
    provider_connect => "provider.connect", "Connect";
    provider_manage => "provider.manage", "Manage";
    provider_saved => "provider.saved", "Other connections";
    provider_custom => "provider.custom", "Add custom";
    provider_switch => "provider.switch", "Use as default";
    provider_remove_prompt => "provider.remove_prompt", "Remove this connection and its saved key from this device?";
    provider_invalid_url => "provider.invalid_url", "Check the base URL";
    provider_key_set => "provider.key_set", "Key configured";
    provider_key_env => "provider.key_env", "Environment key";
    provider_key_needed => "provider.key_needed", "No API key";
    provider_key_unbound => "provider.key_unbound", "Re-enter key";
    provider_auto_model => "provider.auto_model", "Automatic model";
    provider_request_failed => "provider.request_failed", "Could not reach the provider. Check the address and your connection.";
    connection_timeout => "connection.timeout", "Timed out connecting to the provider.";
    stream_idle_timeout => "stream.idle_timeout", "The provider stopped sending data and the connection timed out.";
    completion_timeout => "completion.timeout", "The response exceeded the request time limit.";
    response_unreadable => "response.unreadable", "Could not read the provider’s response.";
    stream_malformed => "stream.malformed", "The provider sent invalid response data.";
    stream_interrupted => "stream.interrupted", "The connection closed before the response was complete.";
    stream_event_too_large => "stream.event_too_large", "A response event exceeded the 4 MiB limit.";
    stream_token_limit => "stream.token_limit", "The model reached its token limit.";
    stream_filtered => "stream.filtered", "The provider’s content filter stopped the response.";
    stream_unfinished_tools => "stream.unfinished_tools", "The model sent incomplete or invalid tool calls. No tools were run.";
    status_compacting => "status.compacting", "Compacting…";
    settings => "settings.title", "Settings";
    session_details => "session.details", "Session Details";
    model => "model", "Model";
    context_window => "context.window", "Context window";
    context_used => "context.used", "Context used";
    context_instructions_tools => "context.instructions_tools", "Instructions and tools";
    context_conversation => "context.conversation", "Conversation";
    context_free => "context.free", "Free";
    context_inspect => "context.inspect", "Inspect context";
    context_filtered => "context.filtered", "Inspect context · exclusions active";
    context_overview => "context.overview", "Overview";
    context_next => "context.next", "Next message";
    context_last => "context.last", "Last request";
    context_reset => "context.reset", "Include all";
    context_system => "context.system", "System & workspace instructions";
    context_skills => "context.skills", "Skills & session updates";
    context_schemas => "context.schemas", "Tool definitions";
    context_history => "context.history", "Conversation history";
    context_files => "context.files", "Attachments & images";
    context_retrieved => "context.retrieved", "Retrieved passages";
    context_summary => "context.summary", "Compaction summary";
    context_calls => "context.calls", "Tool calls & results";
    context_draft => "context.draft", "Draft";
    context_user => "context.user", "You";
    context_assistant => "context.assistant", "Assistant";
    context_sources => "context.sources", "History sources";
    context_included => "context.included", "Included";
    context_excluded => "context.excluded", "Excluded";
    context_book => "context.book", "Selected at send";
    context_scope => "context.scope", "Uncheck sources to omit them from future replies in this chat until restart. Other messages and summaries may still quote them.";
    context_estimate => "context.estimate", "Estimated tokens before retrieval, new skills and live workspace updates.";
    context_prepared => "context.prepared", "Estimated input after retrieval and pruning, before provider formatting. Excludes reasoning.";
    context_wait => "context.wait", "No request prepared yet in this session.";
    context_idle => "context.idle", "Finish the current response or edit to change sources.";
    context_compact_blocked => "context.compact_blocked", "Include all sources in Inspect context before compacting this chat.";
    context_prompt_blocked => "context.prompt_blocked", "Include the last prompt or its attachment before retrying, or send a new message.";
    context_full => "context.full", "Full text";
    context_chapters => "context.chapters", "Selected chapters";
    context_passages => "context.passages", "Ranked passages";
    context_remaining => "context.remaining", "Remaining";
    session_tokens => "session.tokens", "Reported tokens";
    cached_input => "session.cached_input", "Cached input tokens";
    uncached_input => "session.uncached_input", "Uncached input tokens";
    unclassified_input => "session.unclassified_input", "Input without cache data";
    prediction_tokens => "session.prediction_tokens", "Prediction tokens";
    prediction_requests => "session.prediction_requests", "Prediction requests";
    messages => "messages", "Messages";
    reasoning_effort => "reasoning.effort", "Reasoning effort";
    starting_context => "starting.context", "Starting context";
    default_utter => "default.utter", "Default (Utter)";
    none_system_prompt => "none.system_prompt", "None (no system prompt)";
    unavailable => "unavailable", "Unavailable";
    tokens_unit => "tokens.unit", "tokens";
    settings_theme => "settings.theme", "Theme";
    theme_light => "theme.light", "Light";
    theme_paper => "theme.paper", "Paper";
    theme_stone => "theme.stone", "Stone";
    theme_dark => "theme.dark", "Dark";
    theme_midnight => "theme.midnight", "Midnight";
    theme_cursor => "theme.cursor", "Cursor";
    theme_graphite => "theme.graphite", "Graphite";
    theme_espresso => "theme.espresso", "Espresso";
    theme_pine => "theme.pine", "Pine";
    theme_arctic => "theme.arctic", "Arctic";
    theme_obsidian => "theme.obsidian", "Obsidian";
    theme_auto => "theme.auto", "Auto";
    settings_contrast => "settings.contrast", "Contrast";
    contrast_default => "contrast.default", "Default";
    contrast_strong => "contrast.strong", "Strong";
    settings_send_on_enter => "settings.send_on_enter", "Send message";
    settings_send_on_enter_desc => "settings.send_on_enter.desc", "Choose which key sends a message in the chat composer.";
    settings_chat_starters => "settings.chat-start-suggestions", "Chat Starters";
    settings_chat_starters_desc => "settings.chat-start-suggestions.hint", "Show three editable ideas above the composer in new chats.";
    settings_personalized_starters => "settings.chat-start-suggestions.personalized", "Personalized starters";
    settings_personalized_starters_desc => "settings.chat-start-suggestions.personalized.hint", "Favor recurring tasks. The agent can propose new ideas for approval. Turn off to clear local categories.";
    settings_predictions => "settings.predictive-typing-suggestions", "Predictive Typing";
    settings_predictions_hint => "settings.predictive-typing-suggestions.hint", "Suggest a follow-up inside the composer. After a reply, the same model receives the conversation again. This extra request may cost money.";
    settings_prediction_alternatives => "settings.predictions.alternatives", "Suggest up to four messages";
    settings_prediction_alternatives_desc => "settings.predictions.alternatives.desc", "Press Tab on an exact match to cycle through alternative follow-up suggestions.";
    settings_prediction_timeout => "settings.predictions.timeout", "Prediction timeout";
    settings_prediction_timeout_desc => "settings.predictions.timeout.desc", "Maximum time to wait before cancelling a next-message prediction.";
    tab_new_chat => "tab.new_chat", "New chat";
    command_new_desc => "command.new_desc", "Start a fresh chat in a new tab";
    command_export_desc => "command.export_desc", "Save this chat as a Markdown file";
    command_goal_desc => "command.goal_desc", "Set and verify a goal: /goal [objective|pause|resume|edit|verify|budget|off]";
    command_switch_desc => "command.switch_desc", "Change this chat’s model: /switch [model|reset]";
    command_effort_desc => "command.effort_desc", "Set this chat’s reasoning effort: auto, low, medium, high, max";
    command_usage_desc => "command.usage_desc", "Show session, workspace and provider usage";
    command_theme_desc => "command.theme_desc", "Switch theme: light, paper, stone, dark, midnight, cursor, graphite, espresso, pine, arctic, obsidian, auto";
    command_rename_desc => "command.rename_desc", "Rename this chat: /rename <title>";
    command_stats_desc => "command.stats_desc", "Show chat and prediction usage";
    command_settings_desc => "command.settings_desc", "Open Settings: /settings [section or search]";
    reasoning_auto => "effort.auto", "Auto";
    reasoning_low => "effort.low", "Low";
    reasoning_med => "effort.medium", "Med";
    reasoning_high => "effort.high", "High";
    reasoning_max => "effort.max", "Max";
    temperature => "temperature", "Temperature";
    system_prompt => "system.prompt", "System prompt";
    system_prompt_placeholder => "system.prompt_placeholder", "Leave empty to use Utter’s default prompt…";
    changes_next_message => "changes.next_message", "Changes apply to the next message.";
    reset_defaults => "reset.defaults", "Reset defaults";
    export_all => "export.all", "Export all";
    import_btn => "import.btn", "Import";
    import_conflict_title => "import.conflict_title", "Resolve import conflicts";
    import_keep_newer => "import.keep_newer", "Keep newer";
    import_replace_all => "import.replace_all", "Replace matches";
    settings_tab_general => "tab.general", "General";
    settings_tab_appearance => "tab.appearance", "Appearance";
    settings_tab_shortcuts => "tab.shortcuts", "Keyboard Shortcuts";
    settings_tab_model => "tab.model", "Models";
    settings_tab_harness => "tab.harness", "Permissions & Tools";
    settings_tab_providers => "tab.providers", "Providers";
    settings_tab_usage => "tab.usage", "Usage";
    settings_tab_performance => "tab.performance", "Performance & Metrics";
    settings_tab_data => "tab.data", "Data & Reset";
    settings_reset_confirm => "settings.reset_confirm", "Confirm reset";
    settings_reset_cancel => "settings.reset_cancel", "Cancel";
    empty_title => "empty.title", "What should we build today?";
    starter_refresh => "starter.refresh", "Show different suggestions";
    starter_failed => "starter.failed", "Couldn’t load suggestions. Check chat-start-suggestions.json and try More ideas.";
    starter_more => "starter.more", "More ideas";
    starter_goal => "starter.goal", "Paused goal";
    starter_recent => "starter.recent", "Recent workspaces";
    greeting_clock => "greeting.clock", "Time-of-day greeting";
    greeting_clock_desc => "greeting.clock.description", "Use the local time to choose a greeting in new chats.";
    empty_subtitle => "empty.subtitle", "Order in the midst of chaos — ask anything.";
    message_placeholder => "composer.placeholder", "Ask anything, / for actions";
    chat_permissions => "chat.permissions", "This Conversation";
    chat_permissions_hint => "chat.permissions.hint", "Saved tool approval mode for this chat";
    chat_review => "chat.review", "Request Review";
    chat_review_hint => "chat.review.hint", "Ask before unmatched calls and guarded commands.";
    chat_auto => "chat.auto", "Auto";
    chat_auto_review => "chat.auto.review", "Ask before unmatched calls, as set in Settings.";
    chat_auto_turbo => "chat.auto.turbo", "Auto-approve unmatched calls, as set in Settings.";
    chat_from_settings => "chat.from_settings", "From settings";
    chat_turbo => "chat.turbo", "Yolo";
    chat_turbo_hint => "chat.turbo.hint", "Auto-approve unmatched calls, even destructive commands.";
    message_just_now => "message.just_now", "just now";
    deep_think => "deep.think", "Deep Think";
    attach_tooltip => "attach.tooltip", "Attach PDF, EPUB, DOCX, PPTX, images, Markdown, or text";
    commands_tooltip => "commands.tooltip", "Slash commands & skills (/)";
    editing_banner => "editing.banner", "Editing message — sending will replace it and later replies.";
    cancel => "cancel", "Cancel";
    copy => "copy", "Copy";
    copied => "copied", "Copied";
    preview => "preview", "Preview";
    edit => "edit", "Edit";
    regenerate => "regenerate", "Regenerate";
    thinking => "thinking", "Thinking";
    work_live => "work.live", "Working";
    work_history => "work.history", "Work history";
    work_reasoning => "work.reasoning", "Model reasoning";
    work_timed_out => "work.timed_out", "Timed out";
    work_analyzing_verb => "work.verb.analyzing", "Analyzing";
    work_analyzed_verb => "work.verb.analyzed", "Analyzed";
    work_editing_verb => "work.verb.editing", "Editing";
    work_edited_verb => "work.verb.edited", "Edited";
    work_writing_verb => "work.verb.writing", "Writing";
    work_written_verb => "work.verb.written", "Wrote";
    work_expand_activity => "work.expand_activity", "Show activity";
    work_collapse_activity => "work.collapse_activity", "Hide activity";
    done_thinking => "thinking.done", "Done thinking";
    no_response => "no.response", "No response received from the model.";
    slash_menu_title => "slash.menu_title", "Commands & Skills";
    slash_kind_skill => "slash.kind_skill", "Skill";
    slash_kind_action => "slash.kind_action", "Action";
    command_book_desc => "command.book_desc", "Full-book study mode — complete indexing, exact citations & recall";
    command_compact_desc => "command.compact_desc", "Compress chat history into a summary to free tokens";
    book_skill_label => "book.skill_label", "Book Mode";
    book_index_empty => "book.index_empty", "Attach a readable document to index it.";
    book_index_loading => "book.index_loading", "Indexing documents…";
    book_index_retry => "book.index_retry", "Retry indexing";
    book_skill_attach => "book.skill_attach", "Attach book";
    book_skill_context => "book.skill_context", "Book Mode (Full-Book Study)";
    goal_skill_context => "goal.skill_context", "Goal Mode (Autonomous Execution)";
    goal_running => "goal.running", "Goal running";
    goal_verifying => "goal.verifying", "Verifying goal";
    goal_status_paused => "goal.status_paused", "Goal paused";
    goal_complete => "goal.complete", "Goal complete";
    goal_elapsed => "goal.elapsed", "Elapsed";
    goal_rounds => "goal.rounds", "Rounds";
    goal_pause => "goal.pause", "Pause";
    goal_resume => "goal.resume", "Resume";
    goal_verify => "goal.verify", "Verify";
    goal_stop => "goal.stop", "Stop goal";
    goal_missing => "goal.missing", "No goal in this chat. Start one with /goal followed by an objective.";
    goal_invalid => "goal.invalid", "Invalid goal command. Use /goal followed by an objective, pause, resume, edit, verify, budget or off.";
    goal_busy => "goal.busy", "Pause the goal or wait for the current turn to finish first.";
    goal_edit_draft => "goal.edit_draft", "Clear the draft before editing the goal.";
    goal_limit => "goal.limit", "Goal budget reached. Adjust it with /goal budget before resuming.";
    goal_paused => "goal.paused", "Execution paused. Resume when you’re ready.";
    goal_stalled => "goal.stalled", "No further progress. Review the criteria or edit the goal before resuming.";
    goal_review_failed => "goal.review_failed", "Verification failed. Review the work and try again.";
    goal_denied => "goal.denied", "A tool request was denied. Review the goal before resuming.";
    goal_failed => "goal.failed", "The goal run failed. Check the last response before resuming.";
    toast_goal_deactivated => "toast.goal_deactivated", "Goal stopped.";
    workspace_tokens => "usage.workspace_tokens", "All chats tokens";
    provider_label => "usage.provider", "Provider";
    usage_modal_title => "usage.modal_title", "Usage";
    usage_checking => "usage.checking", "checking…";
    usage_not_checked => "usage.not_checked", "not checked yet";
    usage_no_connections => "usage.no_connections", "Connect a provider in Providers to see its usage here.";
    usage_refresh => "usage.refresh", "Refresh";
    usage_activity_heading => "usage.activity_heading", "Activity";
    usage_reported_spend => "usage.reported_spend", "Provider-reported spend";
    usage_estimated_api_cost => "usage.estimated_api_cost", "Estimated API cost";
    usage_quota => "usage.quota", "Account quota";
    usage_rate_limits => "usage.rate_limits", "API rate limits";
    usage_balance => "usage.balance", "Balance";
    usage_stale => "usage.stale", "Last known data";
    usage_reset_passed => "usage.reset_passed", "Reset time passed";
    usage_more_windows => "usage.more_windows", "See all limits in Usage";
    usage_auth => "usage.auth", "Authentication failed. Check your provider credentials.";
    usage_forbidden => "usage.forbidden", "This account cannot access usage data.";
    usage_network => "usage.network", "Could not reach the provider. Check your connection.";
    usage_rate_limited => "usage.rate_limited", "Too many usage checks. Try again later.";
    usage_missing_key => "usage.missing_key", "Add an API key in Providers to check usage.";
    usage_headers_only => "usage.headers_only", "API limits appear when the provider reports them in a response.";
    usage_local => "usage.local", "Local models have no provider quota.";
    usage_chatgpt_quota_signed_out => "usage.chatgpt_quota_signed_out", "Sign in with ChatGPT to see plan quota.";
    usage_chatgpt_manage_hint => "usage.chatgpt_manage_hint", "Plan usage is managed in ChatGPT settings.";
    usage_last_53_weeks => "usage.last_53_weeks", "last 53 weeks";
    usage_quota_unavailable => "usage.quota_unavailable", "Provider usage data is unavailable.";
    usage_window_5h => "usage.window_5h", "5 hours";
    usage_window_7d => "usage.window_7d", "7 days";
    usage_open_chatgpt_settings => "usage.open_chatgpt_settings", "Manage usage";
    usage_open_dashboard => "usage.open_dashboard", "Usage & activity";
    usage_legend_less => "usage.legend_less", "Less";
    usage_legend_more => "usage.legend_more", "More";
    usage_no_requests_day => "usage.no_requests_day", "No requests";
    session_override_badge => "switch.session_badge", "saved for this chat";
    model_this_chat => "model.this_chat", "This chat";
    model_new_chats => "model.new_chats", "New chats";
    chat_provider_missing => "model.missing_connection", "Connection removed. Choose another provider for this chat.";
    book_index_btn => "book.index_btn", "Book Index";
    book_index_search_placeholder => "book.index_search_placeholder", "Filter chapters, pages, or topics…";
    book_index_full_context => "book.index_full_context", "Full book in context";
    book_index_hybrid_context => "book.index_hybrid_context", "Indexed · Dynamic retrieval";
    book_index_study => "book.index_study", "Study";
    book_index_quiz => "book.index_quiz", "Quiz";
    book_index_no_matches => "book.index_no_matches", "No chapters match your filter.";
    compact_action_btn => "compact.action_btn", "Compact";
    compacted_title => "compacted.title", "Conversation compacted";
    compacted_view_summary => "compacted.view_summary", "View summary";
    compacted_hide_summary => "compacted.hide_summary", "Hide summary";
    toast_undo => "toast.undo", "Undo";
    toast_settings_reset => "toast.settings_reset", "Settings reset to defaults.";
    toast_exported_markdown => "toast.exported_markdown", "Conversation exported as Markdown.";
    toast_exported_all => "toast.exported_all", "All conversations exported.";
    toast_no_export => "toast.no_export", "There are no conversations to export.";
    toast_stop_before_edit => "toast.stop_before_edit", "Stop generating before editing a message.";
    toast_book_activated => "toast.book_activated", "Book Mode active — attach a book (PDF, EPUB, DOCX, TXT) to study it in full.";
    toast_book_deactivated => "toast.book_deactivated", "Book Mode turned off.";
    toast_compact_empty => "toast.compact_empty", "Add a few messages before compacting the chat.";
    toast_compact_already => "toast.compact_already", "Already compacted up to the latest message.";
    intro_presents => "intro.presents", "P\u{2009}R\u{2009}E\u{2009}S\u{2009}E\u{2009}N\u{2009}T\u{2009}S";
    intro_continue => "intro.continue", "Continue";
    intro_start => "intro.start", "Start chatting";
    intro_skip => "intro.skip", "Skip";
    intro_appearance => "intro.appearance", "Appearance";
    intro_name => "intro.name", "What should we call you?";
    greeting_placeholder => "greeting.placeholder", "Your name (optional)";
    greeting_label => "greeting.label", "Greeting name";
    greeting_description => "greeting.description", "Only shown in new chats on this device.";
    intro_light => "intro.theme.light", "Light";
    intro_dark => "intro.theme.dark", "Dark";
    intro_cursor => "intro.theme.cursor", "Cursor";
    intro_demo_prompt => "intro.demo_prompt", "What is a black hole, in one sentence?";
    intro_demo_answer => "intro.demo_answer", "A region of space where gravity is so strong that nothing, not even light, can escape it.";
    intro_api_key => "intro.api_key", "API key";
    intro_key_saved => "intro.key_saved", "Key saved on this computer";
    intro_key_env => "intro.key_env", "Key found in .env";
    intro_key_missing => "intro.key_missing", "No key yet. You can add one later in Settings.";
    harness_running => "harness.running", "Running";
    harness_failed => "harness.failed", "Failed";
    approval_title => "approval.title", "Permission requested";
    approval_args_label => "approval.args_label", "Arguments";
    approval_allow_once => "approval.allow_once", "Allow once";
    approval_allow_session => "approval.allow_session", "Allow for session";
    approval_allow_always => "approval.allow_always", "Always for this workspace";
    approval_deny => "approval.deny", "Deny";
    settings_harness => "settings.harness", "Agent Harness";
    settings_harness_enable => "harness.enable", "Enable agent tools";
    settings_harness_hint => "harness.hint", "The assistant can read and edit files and run commands when a trusted folder is configured.";
    settings_harness_yolo => "harness.yolo", "YOLO auto-approval";
    settings_harness_yolo_hint => "harness.yolo.hint", "Automatically approves calls not covered by a rule, including guarded shell commands.";
    settings_trusted_folders => "harness.folders", "Trusted folders";
    settings_trusted_folders_empty => "harness.folders.empty", "No trusted folders yet. File and shell tools need one.";
    settings_add_folder => "settings.add_folder", "Add folder";
    settings_remove => "settings.remove", "Remove";
    settings_max_iterations => "harness.max_rounds", "Max tool rounds";
    settings_shell_timeout => "harness.shell_timeout", "Shell timeout (seconds)";
    status_tool_round => "status.tool_round", "Running tools";
    status_terminal => "status.terminal", "Running command";
    terminal_mode_badge => "terminal.mode_badge", "Terminal";
    terminal_empty_command => "terminal.empty_command", "Enter a command after !! to run it in the terminal.";
    terminal_rerun => "terminal.rerun", "Run again";
    terminal_no_output => "terminal.no_output", "(no output)";
    terminal_local_only => "terminal.local_only", "Runs locally · visible to model";
    terminal_send_tooltip => "terminal.send_tooltip", "Run in terminal";
    toast_harness_budget => "toast.harness_budget", "Stopped: tool round limit reached";
    toast_folder_added => "toast.folder_added", "Trusted folder added";
    toast_folder_removed => "toast.folder_removed", "Trusted folder removed";
    settings_saved_rules => "settings.saved_rules", "Saved tool rules";
    settings_mcp_servers => "settings.mcp.servers", "MCP servers";
    settings_mcp_hint => "settings.mcp.hint", "Configure stdio MCP servers under \"mcpServers\" in mcp.json, then reload. Servers run only while agent tools are enabled.";
    settings_mcp_open_config => "settings.mcp.open_config", "Open mcp.json";
    settings_mcp_reload => "settings.mcp.reload", "Reload";
    settings_mcp_empty => "settings.mcp.empty", "No MCP servers configured.";
    mcp_status_not_started => "mcp.status.not_started", "Not started";
    mcp_status_starting => "mcp.status.starting", "Starting…";
    mcp_status_started => "mcp.status.started", "Started";
    mcp_status_error => "mcp.status.error", "Error";
    harness_cancelled => "harness.cancelled", "cancelled";
    changes_title => "changes.title", "Agent changes";
    changes_button => "changes.button", "Changes";
    changes_scope => "changes.scope", "Recorded edits and file writes only. Shell and MCP changes aren’t tracked.";
    changes_empty => "changes.empty", "No recorded file changes in this chat.";
    changes_close => "changes.close", "Close changes";
    changes_wait => "changes.wait", "Finish this response before reviewing changes.";
    changes_prev => "changes.previous", "Previous turn with changes";
    changes_next => "changes.next", "Next turn with changes";
    changes_turn => "changes.turn", "Turn";
    changes_refresh => "changes.refresh", "Check files";
    changes_files => "changes.files", "Files";
    changes_added => "changes.added", "Added";
    changes_modified => "changes.modified", "Modified";
    changes_deleted => "changes.deleted", "Deleted on disk";
    changes_conflict => "changes.conflict", "Changed on disk";
    changes_blocked => "changes.blocked", "Cannot verify file";
    changes_superseded => "changes.superseded", "Later write";
    changes_checking => "changes.checking", "Checking…";
    changes_verified => "changes.verified", "Matches disk";
    changes_no_backup => "changes.no_backup", "No backup";
    changes_review => "changes.review", "Review restore";
    changes_accept => "changes.accept", "Accept";
    changes_accepted => "changes.accepted", "Accepted";
    changes_unaccept => "changes.unaccept", "Mark unreviewed";
    changes_explain => "changes.explain", "Changes are already on disk. Accept marks a change as reviewed.";
    changes_diff_empty => "changes.diff_empty", "No line diff was recorded for this write.";
    changes_diff_large => "changes.diff_large", "Diff too large to display.";
    changes_diff_title => "changes.diff_title", "Recorded diff";
    changes_undo_turn => "changes.undo_turn", "Restore turn";
    changes_confirm => "changes.confirm", "Confirm restore";
    changes_restore_note => "changes.restore_note", "Restore the listed files, including accepted changes? Added files will be removed. If any file no longer matches, restore stops.";
    changes_remove => "changes.remove", "Remove";
    changes_restore => "changes.restore", "Restore";
    changes_done => "changes.done", "Restore completed.";
    changes_restore_error => "changes.restore_error", "Restore stopped. Check the file statuses and backups. Completed restores are marked.";
    changes_editor => "changes.editor", "Open in editor";
    changes_choose_editor => "changes.choose_editor", "Choose editor executable";
    changes_editor_failed => "changes.editor_failed", "Couldn’t open this file. Check the trusted folder, read rules and editor.";
    changes_refresh_failed => "changes.refresh_failed", "Couldn’t check files. Reopen Agent changes to try again.";
    harness_revert => "harness.revert", "Revert";
    harness_restored => "harness.restored", "Restored";
    approval_bash_warning => "approval.bash_warning", "Runs a shell command with access to your workspace.";
    open_export_folder => "open.export_folder", "Open folder";
    export_folder_denied => "export.folder_denied", "Export saved. Access denied opening the folder. Open it manually.";
    toast_import_failed => "toast.import_failed", "Import was interrupted. Please try again.";
    attachment_picker_filter => "attachment.picker_filter", "Documents & Code";
    attachment_busy => "attachment.busy", "Wait for the current files or cancel before adding more.";
    attachment_stop_first => "attachment.stop_first", "Stop the response before attaching files.";
    attachment_submit_blocked => "attachment.submit_blocked", "Wait for the files or cancel before sending.";
    attachment_mode_limit => "attachment.mode_limit", "Files exceed this mode’s limit. Switch to /book or remove files before sending.";
    attachment_shortened => "attachment.shortened", "Partial";
    restore_busy => "restore.busy", "A tool is running. Try reverting when it finishes.";
    restore_working => "restore.working", "Checking files for restore…";
    restore_unavailable => "restore.unavailable", "Could not safely restore. Check the file, backup and trusted folder, then try again.";
    restore_changed => "restore.changed", "This file changed after the agent wrote it. Replace it?";
    restore_missing => "restore.missing", "This file was removed. Recreate it from the backup?";
    restore_unknown => "restore.unknown", "Utter can’t verify whether this file changed. Replace it?";
    restore_direction => "restore.direction", "− Current file   + Restored version";
    restore_excerpt => "restore.excerpt", "Excerpt at the first difference (byte offset): − current, + restored";
    restore_same => "restore.same", "No content differences.";
    restore_oversized => "restore.oversized", "This file exceeds 8 MiB. Reverting will discard its current contents without a safety backup.";
    restore_copy_failed => "restore.copy_failed", "Couldn’t save a safety backup. Reverting will discard the current contents.";
    restore_without_backup => "restore.without_backup", "Revert without backup";
    note_safety_backup_skipped => "note.safety_backup_skipped", "(current file too large for safety backup; restore proceeded without one)";
    note_safety_backup_failed => "note.safety_backup_failed", "(safety backup failed; restore proceeded without one)";
    label_api_key => "label.api_key", "API Key";
    label_api_base_url => "label.api_base_url", "API Base URL";
    label_web_search_backend => "label.web_search_backend", "Web Search Backend";
    web_search_auto => "web.search.auto", "Auto";
    label_searxng_url => "label.searxng_url", "SearXNG Endpoint (optional)";
    searxng_placeholder => "placeholder.searxng", "https://searx.example (self-hosted)";
    web_search_keyless_hint => "web.search.keyless_hint", "Using keyless search (DuckDuckGo, Bing, Wikipedia). Sign in with ChatGPT or add TAVILY/EXA/BRAVE/PERPLEXITY/KAGI/JINA/FIRECRAWL/OLLAMA/ANTHROPIC/GEMINI keys in .env for priority backends.";
    refresh_models => "refresh.models", "Refresh Models";
    toast_refreshing_models => "toast.refreshing_models", "Refreshing model catalog…";
    find_placeholder => "find.placeholder", "Find in conversation…";
    rename_placeholder => "chat.rename.placeholder", "Chat title…";
    api_key_placeholder => "api.key_placeholder", "sk-… (or set API_KEY in .env)";
    root_label => "root.label", "(root)";
    settings_motion => "settings.motion", "Motion";
    motion_full => "motion.full", "Full";
    motion_balanced => "motion.balanced", "Balanced";
    motion_none => "motion.none", "None";
    send => "send", "Send";
    stop => "stop", "Stop";
    scroll_to_bottom => "scroll.to_bottom", "Scroll to bottom";
    settings_language => "settings.language", "Language";
    settings_language_desc => "settings.language.desc", "Choose the interface copy language. Chat messages are never modified.";
    settings_search_placeholder => "settings.search.placeholder", "Search settings";
    settings_search_title => "settings.search.title", "Search Results";
    settings_search_clear => "settings.search.clear", "Clear search";
    settings_cat_preferences => "settings.cat.preferences", "Preferences";
    settings_cat_agent => "settings.cat.agent", "Agent";
    settings_cat_workspace => "settings.cat.workspace", "Workspace";
    settings_cat_folders => "settings.cat.folders", "Trusted Folders";
    settings_sub_general => "settings.sub.general", "Configure language, chat composer input, next-message predictions, and app details.";
    settings_sub_appearance => "settings.sub.appearance", "Personalize Utter’s palette, surface contrast edges, and motion intensity.";
    settings_sub_shortcuts => "settings.sub.shortcuts", "Navigate tabs, search conversations, and drive the composer from your keyboard.";
    settings_sub_model => "settings.sub.model", "Choose a provider, model and reasoning effort for this chat or new chats. Temperature and system instructions apply to all chats.";
    settings_sub_providers => "settings.sub.providers", "Manage shared connections, the default for new chats, and web search.";
    settings_sub_harness => "settings.sub.harness", "Manage local agent tools, trusted folders, execution limits, permission rules, and MCP servers.";
    settings_sub_usage => "settings.sub.usage", "Review limits and balances for all connected providers and workspace activity.";
    settings_sub_performance => "settings.sub.performance", "Live resource usage for the Utter process.";
    settings_sub_data => "settings.sub.data", "Back up conversations, import archives, or restore settings to defaults.";
    performance_cpu => "performance.cpu", "CPU usage";
    performance_cpu_desc => "performance.cpu.desc", "Share of total logical CPU capacity";
    performance_ram => "performance.ram", "RAM";
    performance_ram_desc => "performance.ram.desc", "Resident memory, including shared pages";
    performance_ram_private_desc => "performance.ram.desc.private", "Private working set, matching Task Manager";
    performance_gpu => "performance.gpu", "GPU usage";
    performance_gpu_desc => "performance.gpu.desc", "Utter’s busiest engine across all GPUs";
    performance_gpu_dedicated => "performance.gpu.dedicated", "Dedicated GPU memory";
    performance_gpu_shared => "performance.gpu.shared", "Shared GPU memory";
    performance_sampling => "performance.sampling", "Sampling…";
    performance_unavailable => "performance.unavailable", "Unavailable";
    performance_scope => "performance.scope", "Updates about once a second while this tab is visible. Excludes shell tools and model servers running in other processes or on other machines.";
    settings_group_interface => "settings.group.interface", "Interface";
    settings_group_input => "settings.group.input", "Input Box";
    settings_group_application => "settings.group.application", "Application";
    settings_group_appearance => "settings.group.appearance", "Appearance";
    settings_group_palette => "settings.group.palette", "Theme Palette";
    settings_group_default_model => "settings.group.default_model", "Provider, model & reasoning";
    settings_group_generation => "settings.group.generation", "Generation & Reasoning";
    settings_group_primary_provider => "settings.group.primary_provider", "Model Connections";
    settings_group_web_search => "settings.group.web_search", "Web Search";
    settings_group_limits => "settings.group.limits", "Execution Limits";
    settings_group_conversations => "settings.group.conversations", "Conversations";
    settings_group_defaults => "settings.group.defaults", "Defaults";
    settings_group_shortcuts_workspace => "settings.group.shortcuts_workspace", "Workspace & Tabs";
    settings_group_shortcuts_composer => "settings.group.shortcuts_composer", "Chat & Composer";
    settings_group_quota => "settings.group.quota", "Provider usage";
    settings_group_activity => "settings.group.activity", "Workspace Activity";
    settings_app_version => "settings.app_version", "App version";
    dev_build_badge => "app.dev_build_badge", "DEVELOPMENT";
    dev_build_badge_tooltip => "app.dev_build_badge.tooltip", "Built from source (development build)";
    settings_updates_desc => "settings.updates.desc", "Check GitHub Releases for a newer version of Utter Harness.";
    update_check_btn => "update.check", "Check for updates";
    update_checking => "update.checking", "Checking…";
    update_up_to_date => "update.up_to_date", "You’re up to date.";
    update_install_btn => "update.install", "Update & restart";
    update_release_notes => "update.release_notes", "Release notes";
    update_open_releases => "update.open_releases", "Open releases";
    update_download_manually => "update.download_manually", "Download update";
    update_verifying => "update.verifying", "Verifying checksum…";
    update_installing => "update.installing", "Installing update…";
    update_installed => "update.installed", "Update ready. Restart to use the new version.";
    update_restart => "update.restart", "Restart now";
    update_deferred => "update.deferred", "Update ready. Finish active work, then restart from Settings → General.";
    update_dev_build_hint => "update.dev_build_hint", "In-app replacement is disabled in development builds. Download the release package manually.";
    update_read_only_hint => "update.read_only_hint", "Utter can’t write to its install folder. Download and install the update manually.";
    update_no_asset_hint => "update.no_asset_hint", "No verified package is published for this platform yet. View the release on GitHub.";
    update_busy => "update.busy", "Stop active chats or pending approvals before installing an update.";
    update_relaunch_failed => "update.relaunch_failed", "Utter Harness could not finish the update automatically. Please open Utter Harness again.";
    settings_shortcut_label => "settings.shortcut.label", "Open Settings";
    settings_shortcut_desc => "settings.shortcut.desc", "Toggle this Settings dialog from anywhere in Utter.";
    theme_light_desc => "theme.light.desc", "Crisp Cloud surfaces with Navy ink.";
    theme_paper_desc => "theme.paper.desc", "Warm editorial off-white with muted terracotta accent.";
    theme_stone_desc => "theme.stone.desc", "Neutral warm-gray daylight with deep sage accent.";
    theme_dark_desc => "theme.dark.desc", "Deep Navy workspace with Blurple focus.";
    theme_midnight_desc => "theme.midnight.desc", "Deeper Navy surfaces for low-light rooms.";
    theme_cursor_desc => "theme.cursor.desc", "Matte obsidian surfaces with white ink and warm peach accent.";
    theme_graphite_desc => "theme.graphite.desc", "Neutral zinc-charcoal surfaces with calm steel-blue accent.";
    theme_espresso_desc => "theme.espresso.desc", "Warm dark umber surfaces with muted brass accent.";
    theme_pine_desc => "theme.pine.desc", "Low-glare deep forest slate with sage-mint accent.";
    theme_arctic_desc => "theme.arctic.desc", "Cool dusty slate-blue with glacial-blue accent.";
    theme_obsidian_desc => "theme.obsidian.desc", "Vertical silver-to-gunmetal-to-obsidian gradient.";
    theme_auto_desc => "theme.auto.desc", "Follows your system appearance automatically.";
    settings_theme_desc => "settings.theme.desc", "Choose system, light, or dark appearance.";
    settings_theme_preset => "settings.theme.preset", "Preset";
    settings_theme_preset_desc => "settings.theme.preset.desc", "Select the active color palette preset.";
    settings_theme_bg => "settings.theme.bg", "Background";
    settings_theme_fg => "settings.theme.fg", "Foreground";
    settings_theme_accent => "settings.theme.accent", "Accent";
    settings_contrast_desc => "settings.contrast.desc", "Strengthen borders, dividers, control separation, and secondary text contrast.";
    settings_reasoning_desc => "settings.reasoning.desc", "Controls how deeply reasoning models think before replying.";
    settings_temperature_desc => "settings.temperature.desc", "Higher values increase variety. Double-click the slider to reset to 0.7.";
    settings_session_override_reset => "settings.session_override.reset", "Use default";
    provider_subscriptions_desc => "provider.subscriptions.desc", "Connect providers, coding plans, or token subscriptions.";
    provider_apikey_desc => "provider.apikey.desc", "Connect OpenAI-compatible endpoints, Anthropic, Gemini, OpenRouter, or custom hosts.";
    provider_connected => "provider.connected", "Connected";
    provider_not_configured => "provider.not_configured", "Not connected";
    settings_max_iterations_desc => "settings.max_iterations.desc", "Maximum consecutive tool rounds per assistant turn (1–50).";
    settings_shell_timeout_desc => "settings.shell_timeout.desc", "Default timeout for local shell commands (5–300 s).";
    settings_usage_requests => "settings.usage.requests", "Requests";
    settings_usage_tokens => "settings.usage.tokens", "Tokens";
    settings_usage_est_cost => "settings.usage.est_cost", "Est. spend";
    settings_usage_heatmap_title => "settings.usage.heatmap_title", "53-week activity heatmap";
    settings_usage_heatmap_desc => "settings.usage.heatmap_desc", "Inspect daily requests, tokens, provider-reported spend, and estimated API cost across the past year.";
    settings_usage_open_heatmap => "settings.usage.open_heatmap", "Open heatmap";
    settings_export_all_desc => "settings.export_all.desc", "Save every conversation to a JSON archive. API keys are never exported.";
    settings_import_desc => "settings.import.desc", "Restore or merge conversations from an Utter JSON export.";
    settings_reset_desc => "settings.reset.desc", "Restore general, contrast, motion, model, and harness settings to defaults. Theme, chats, and provider keys stay untouched.";
    shortcut_new_tab => "shortcut.new_tab", "New tab";
    shortcut_close_tab => "shortcut.close_tab", "Close active tab";
    shortcut_jump_tab => "shortcut.jump_tab", "Jump to tab 1–9";
    shortcut_cycle_tabs => "shortcut.cycle_tabs", "Cycle open tabs";
    shortcut_open_settings => "shortcut.open_settings", "Open Settings";
    shortcut_send_message => "shortcut.send_message", "Send message";
    shortcut_new_line => "shortcut.new_line", "Insert new line";
    shortcut_find_chat => "shortcut.find_chat", "Find in conversation";
    shortcut_slash_commands => "shortcut.slash_commands", "Slash commands & skills";
    shortcut_dismiss_stop => "shortcut.dismiss_stop", "Dismiss overlay or stop reply";
    shortcut_search_settings => "shortcut.search_settings", "Focus search in Settings";
    shortcut_prev_prompt => "shortcut.prev_prompt", "Previous prompt";
    shortcut_next_prompt => "shortcut.next_prompt", "Next prompt";
    collapse_message => "message.collapse", "Collapse message";
    expand_message => "message.expand", "Expand message";
    message_collapsed_label => "message.collapsed", "Collapsed";
    collapse_reasoning => "work.collapse_reasoning", "Collapse reasoning";
    expand_reasoning => "work.expand_reasoning", "Expand reasoning";
    regenerating_replacing => "message.regenerating", "Regenerating…";
    timeline_awaiting_reply => "timeline.awaiting_reply", "No response yet";
    timeline_jump_to_prompt => "timeline.jump_to_prompt", "Jump to prompt";
    timeline_prev_prompt => "timeline.prev_prompt", "Previous prompt";
    timeline_next_prompt => "timeline.next_prompt", "Next prompt";
    continued_turn => "message.continued_turn", "Continued";
    tab_has_draft => "tab.has_draft", "Draft";
    command_fork_desc => "command.fork_desc", "Branch this chat into a new tab: /fork [title]";
    fork_from_message => "chat.fork_from_message", "Fork from here";
    fork_chat => "chat.fork", "Fork conversation";
    toast_fork_empty => "toast.fork_empty", "Nothing to fork in an empty chat.";
    toast_stop_before_fork => "toast.stop_before_fork", "Stop the current reply before forking.";
    generate_reply => "chat.generate_reply", "Generate reply";
    shortcut_command_palette => "shortcut.command_palette", "Command palette";
    palette_placeholder => "palette.placeholder", "Jump to chat, command, theme, or setting…";
    palette_check_updates => "palette.check_updates", "Check for updates";
    palette_cat_chats => "palette.cat.chats", "Chats";
    palette_cat_actions => "palette.cat.actions", "Actions";
    palette_cat_commands => "palette.cat.commands", "Slash Commands";
    palette_cat_themes => "palette.cat.themes", "Themes";
    palette_cat_settings => "palette.cat.settings", "Settings";
    palette_badge_active => "palette.badge.active", "Active";
    palette_toggle_contrast => "palette.toggle_contrast", "Toggle Strong Contrast";
    palette_no_matches => "palette.no_matches", "No matching chats or commands.";
    palette_footer_nav => "palette.footer.nav", "↑↓ navigate · ↵ run";
    palette_footer_prefixes => "palette.footer.prefixes", "> commands · # chats";
    toast_contrast_strong => "toast.contrast_strong", "Strong contrast enabled.";
    toast_contrast_default => "toast.contrast_default", "Default contrast restored.";
    sidebar_pin_chat => "sidebar.pin_chat", "Pin chat";
    sidebar_unpin_chat => "sidebar.unpin_chat", "Unpin chat";
    sidebar_pinned_badge => "sidebar.pinned_badge", "Pinned";
    sidebar_section_pinned => "sidebar.section.pinned", "Pinned";
    sidebar_section_chats => "sidebar.section.chats", "Chats";
    sidebar_all_chats => "sidebar.filter.all", "All";
    sidebar_new_folder => "sidebar.new_project", "New project";
    sidebar_new_folder_placeholder => "sidebar.new_project.placeholder", "Project name…";
    sidebar_remove_from_folder => "sidebar.remove_from_project", "Remove from project";
    sidebar_delete_folder => "sidebar.remove_project", "Remove project and keep chats";
    sidebar_remove_project_hint => "sidebar.remove_project.hint", "This removes the project from the sidebar. Its chats and files will be kept.";
    sidebar_remove_project_confirm => "sidebar.remove_project.confirm", "Remove project";
    sidebar_project_hint => "sidebar.project_hint", "Choose a folder for project chats";
    sidebar_project_access => "sidebar.project_access", "With Agent Harness enabled, chats in this project can read and change files, run commands and send project instructions to the provider. Your approval rules apply.";
    sidebar_project_disabled => "sidebar.project_disabled", "Agent Harness is off. Enable it in Settings to use project files and instructions.";
    sidebar_project_trust => "sidebar.project_trust", "Trust folder";
    sidebar_project_invalid => "sidebar.project_invalid", "Choose an accessible folder.";
    sidebar_project_name_taken => "sidebar.project_name_taken", "Choose a unique project name.";
    sidebar_project_busy => "sidebar.project_busy", "Stop the active reply before changing its project.";
    sidebar_edit_tags => "sidebar.edit_tags", "Edit tags…";
    sidebar_tags_placeholder => "sidebar.tags.placeholder", "rust, design, urgent…";
    sidebar_tags_hint => "sidebar.tags.hint", "Separate tags with commas. Click a tag below to toggle it.";
    sidebar_move_to_folder => "sidebar.move_to_project", "Project";
    sidebar_search_books_on => "sidebar.search_books.on", "Searching inside /book documents (click to turn off)";
    sidebar_search_books_off => "sidebar.search_books.off", "Also search inside /book document bodies";
    sidebar_empty_filter => "sidebar.empty_filter", "No conversations in this filter.";
    sidebar_empty_project => "sidebar.empty_project", "No chats in this project yet.";
    save => "action.save", "Save";
}

impl Language {
    pub fn web_search_priority_hint(self, backends: &str) -> String {
        phrase!(
            self,
            "web.search.priority_hint",
            "Priority backends: {backends} · Keyless fallback: DuckDuckGo, Bing, Wikipedia",
            backends
        )
    }

    pub fn goal_verifier(self, model: &str) -> String {
        phrase!(self, "goal.verifier", "Verifier: {model}", model)
    }

    pub fn goal_evidence(self, evidence: &str) -> String {
        phrase!(self, "goal.evidence", "Evidence: {evidence}", evidence)
    }

    pub fn forked_from_parent(self, parent: &str) -> String {
        phrase!(self, "chat.forked_from_parent", "From {parent}", parent)
    }

    pub fn forked_from_tooltip(self, parent: &str) -> String {
        phrase!(
            self,
            "chat.forked_from_tooltip",
            "Branched from “{parent}” — click to open original",
            parent
        )
    }

    pub fn branch_count_badge(self, count: usize) -> String {
        if count == 1 {
            phrase!(self, "chat.branch_count.one", "{count} branch", count)
        } else {
            phrase!(self, "chat.branch_count.other", "{count} branches", count)
        }
    }

    pub fn toast_forked(self, title: &str) -> String {
        phrase!(self, "toast.forked", "Branched into “{title}”.", title)
    }

    pub fn palette_theme_item(self, theme_name: &str) -> String {
        phrase!(
            self,
            "palette.theme_item",
            "Theme: {theme_name}",
            theme_name
        )
    }

    pub fn palette_settings_item(self, section: &str) -> String {
        phrase!(
            self,
            "palette.settings_item",
            "Settings: {section}",
            section
        )
    }

    pub fn toast_folder_created(self, name: &str) -> String {
        phrase!(
            self,
            "toast.folder_created",
            "Created project “{name}”.",
            name
        )
    }

    pub fn sidebar_remove_project_title(self, name: &str) -> String {
        phrase!(
            self,
            "sidebar.remove_project.title",
            "Remove “{name}”?",
            name
        )
    }

    pub fn toast_folder_deleted(self, name: &str) -> String {
        phrase!(
            self,
            "toast.folder_deleted",
            "Removed project “{name}”. Chats and files were kept.",
            name
        )
    }

    pub fn sidebar_tags_title(self, title: &str) -> String {
        phrase!(self, "sidebar.tags_title", "Tags for “{title}”", title)
    }

    // Saved reasons are English fallbacks or feedback from the model.
    pub fn goal_reason(self, reason: &str) -> &str {
        if self == Self::DevTerms {
            for label in [
                Self::goal_limit,
                Self::goal_paused,
                Self::goal_stalled,
                Self::goal_review_failed,
                Self::goal_denied,
                Self::goal_failed,
            ] {
                if reason == label(Self::English) {
                    return label(self);
                }
            }
        }
        reason
    }

    pub fn settings_search_count(self, count: usize, query: &str) -> String {
        if count == 1 {
            phrase!(
                self,
                "settings.search.count.one",
                "{count} setting matching “{query}”",
                count,
                query
            )
        } else {
            phrase!(
                self,
                "settings.search.count.other",
                "{count} settings matching “{query}”",
                count,
                query
            )
        }
    }

    pub fn settings_search_empty(self, query: &str) -> String {
        phrase!(
            self,
            "settings.search.empty",
            "No settings match “{query}”.",
            query
        )
    }

    pub fn local_context_tokens(self, tokens: &str) -> String {
        phrase!(
            self,
            "provider.local.context_tokens",
            "Context window · {tokens} tokens",
            tokens
        )
    }

    pub fn settings_session_override_note(self, model: &str) -> String {
        phrase!(
            self,
            "settings.session_override.note",
            "This chat: {model}",
            model
        )
    }

    pub fn settings_send_key_mod_enter(self) -> &'static str {
        if cfg!(target_os = "macos") {
            "⌘+Enter"
        } else {
            "Ctrl+Enter"
        }
    }

    pub fn message_age(self, minutes: i64) -> String {
        match minutes {
            ..=0 => self.message_just_now().to_owned(),
            1..60 => phrase!(self, "message.minutes_ago", "{minutes}m ago", minutes),
            60..1440 => {
                let hours = minutes / 60;
                phrase!(self, "message.hours_ago", "{hours}h ago", hours)
            }
            _ => {
                let days = minutes / 1440;
                phrase!(self, "message.days_ago", "{days}d ago", days)
            }
        }
    }

    pub fn sidebar_chat_age(self, secs: i64) -> String {
        let secs = secs.max(0);
        match secs {
            ..60 => term!(self, "sidebar.age.now", "now").to_owned(),
            60..3_600 => {
                let minutes = secs / 60;
                phrase!(self, "sidebar.age.minutes", "{minutes}m", minutes)
            }
            3_600..86_400 => {
                let hours = secs / 3_600;
                phrase!(self, "sidebar.age.hours", "{hours}h", hours)
            }
            86_400..604_800 => {
                let days = secs / 86_400;
                phrase!(self, "sidebar.age.days", "{days}d", days)
            }
            604_800..2_592_000 => {
                let weeks = secs / 604_800;
                phrase!(self, "sidebar.age.weeks", "{weeks}w", weeks)
            }
            2_592_000..31_536_000 => {
                let months = secs / 2_592_000;
                phrase!(self, "sidebar.age.months", "{months}mo", months)
            }
            _ => {
                let years = secs / 31_536_000;
                phrase!(self, "sidebar.age.years", "{years}y", years)
            }
        }
    }

    pub fn provider_plan_key_hint(self, plan: &str) -> String {
        phrase!(
            self,
            "provider.plan_key_hint",
            "Use an API key from your {plan} subscription.",
            plan
        )
    }

    pub fn model_modal_use_custom(self, model: &str, provider: &str) -> String {
        phrase!(
            self,
            "model.modal.use_custom",
            "Use “{model}” on {provider}",
            model,
            provider
        )
    }

    pub fn provider_toast_disconnected(self, provider: &str) -> String {
        phrase!(
            self,
            "provider.toast.disconnected",
            "Disconnected from {provider}.",
            provider
        )
    }

    pub fn message_cache_hit(self, pct: u64) -> String {
        phrase!(self, "message.cache_hit", "{pct}% cached", pct)
    }

    pub fn message_cache_tooltip(
        self,
        cached: u64,
        uncached: u64,
        prompt: u64,
        cache_write: Option<u64>,
    ) -> String {
        match cache_write.filter(|&w| w > 0) {
            Some(write) => phrase!(
                self,
                "message.cache_tooltip_write",
                "Prompt cache: {cached} cached · {uncached} uncached · {write} write ({prompt} input)",
                cached,
                uncached,
                write,
                prompt
            ),
            None => phrase!(
                self,
                "message.cache_tooltip",
                "Prompt cache: {cached} cached · {uncached} uncached ({prompt} input)",
                cached,
                uncached,
                prompt
            ),
        }
    }

    pub fn worked_for(self, duration: &str) -> String {
        phrase!(self, "work.duration", "Worked for {duration}", duration)
    }

    pub fn work_exited_code(self, code: i32) -> String {
        phrase!(self, "work.exited_code", "Exited with code {code}", code)
    }

    pub fn timeline_prompt_of(self, index: usize, total: usize) -> String {
        phrase!(
            self,
            "timeline.prompt_of",
            "{index} of {total}",
            index,
            total
        )
    }

    pub fn message_lines_count(self, lines: usize) -> String {
        if lines == 1 {
            phrase!(self, "message.lines.one", "{lines} line", lines)
        } else {
            phrase!(self, "message.lines.other", "{lines} lines", lines)
        }
    }

    pub fn activity_group(self, tool: &str, count: usize) -> String {
        match tool {
            "read_file" => phrase!(self, "work.read_group", "Analyzed {count} files", count),
            "list_dir" => phrase!(self, "work.list_group", "Listed {count} directories", count),
            "grep" | "glob" => phrase!(self, "work.search_group", "Ran {count} searches", count),
            "web_search" => phrase!(
                self,
                "work.web_search_group",
                "Ran {count} web searches",
                count
            ),
            "web_fetch" => phrase!(self, "work.web_fetch_group", "Fetched {count} pages", count),
            "edit" => phrase!(self, "work.edit_group", "Edited {count} files", count),
            "write_file" => phrase!(self, "work.write_group", "Wrote {count} files", count),
            "bash" => phrase!(self, "work.shell_group", "Ran {count} commands", count),
            _ => phrase!(
                self,
                "work.other_group",
                "Called {tool} {count} times",
                tool,
                count
            ),
        }
    }

    pub fn activity_label(self, tool: &str, args: &str, running: bool) -> String {
        match (tool, running) {
            ("read_file", true) => phrase!(self, "work.reading", "Analyzing {args}", args),
            ("read_file", false) => phrase!(self, "work.read", "Analyzed {args}", args),
            ("list_dir", true) => phrase!(self, "work.listing", "Listing {args}", args),
            ("list_dir", false) => phrase!(self, "work.listed", "Listed {args}", args),
            ("glob" | "grep", true) => {
                phrase!(self, "work.searching", "Searching for {args}", args)
            }
            ("glob" | "grep", false) => phrase!(self, "work.searched", "Searched for {args}", args),
            ("web_search", true) => phrase!(
                self,
                "work.web_searching",
                "Searching the web for {args}",
                args
            ),
            ("web_search", false) => phrase!(
                self,
                "work.web_searched",
                "Searched the web for {args}",
                args
            ),
            ("web_fetch", true) => phrase!(self, "work.web_fetching", "Fetching {args}", args),
            ("web_fetch", false) => phrase!(self, "work.web_fetched", "Fetched {args}", args),
            ("edit", true) => phrase!(self, "work.editing", "Editing {args}", args),
            ("edit", false) => phrase!(self, "work.edited", "Edited {args}", args),
            ("write_file", true) => phrase!(self, "work.writing", "Writing {args}", args),
            ("write_file", false) => phrase!(self, "work.written", "Wrote {args}", args),
            ("bash" | "terminal", true) => phrase!(self, "work.running", "Running {args}", args),
            ("bash" | "terminal", false) => phrase!(self, "work.ran", "Ran {args}", args),
            ("read_skill", true) => {
                phrase!(self, "work.skill_loading", "Loading skill {args}", args)
            }
            ("read_skill", false) => {
                phrase!(self, "work.skill_loaded", "Loaded skill {args}", args)
            }
            ("update_plan", true) => term!(self, "work.plan_updating", "Updating plan").into(),
            ("update_plan", false) => term!(self, "work.plan_updated", "Updated plan").into(),
            _ => phrase!(self, "work.other", "{tool} {args}", tool, args),
        }
    }

    #[cfg(test)]
    pub fn context_readout(self, used: usize, window: Option<u64>) -> String {
        let Some(limit) = window.filter(|&n| n > 0) else {
            return phrase!(self, "context.count", "{used} tokens", used);
        };
        let percent = (used as f64 * 100.0 / limit as f64).min(100.0);
        if limit >= 1000 {
            let thousands = limit as f64 / 1000.0;
            phrase!(
                self,
                "context.ratio_k",
                "{percent:.1}%/{thousands:.0}K",
                percent,
                thousands
            )
        } else {
            let pct_str = format!("{percent:.1}");
            phrase!(self, "context.ratio", "{pct_str}%/{limit}", pct_str, limit)
        }
    }

    pub fn context_percent_used(self, pct: f64) -> String {
        let clamped = pct.clamp(0.0, 100.0);
        let pct_str = if clamped > 0.0 && clamped < 1.0 {
            format!("{clamped:.1}")
        } else {
            format!("{:.0}", clamped.round())
        };
        phrase!(self, "context.percent_used", "{pct_str}% used", pct_str)
    }

    pub fn context_of_limit(self, used: &str, limit: &str) -> String {
        phrase!(
            self,
            "context.of_limit",
            "{used} of {limit} tokens",
            used,
            limit
        )
    }

    pub fn usage_percent_left(self, pct: u8) -> String {
        phrase!(self, "usage.percent_left", "{pct}% left", pct)
    }

    pub fn usage_resets_in(self, countdown: &str) -> String {
        phrase!(self, "usage.resets_in", "Resets in {countdown}", countdown)
    }

    pub fn prediction_more(self, count: usize) -> String {
        phrase!(
            self,
            "composer.prediction.more",
            " <tab> {count} more",
            count
        )
    }

    pub fn continue_prompt(self) -> &'static str {
        "Continue from where the previous answer stopped, without repeating it."
    }

    pub fn storage_corrupt_state(self, backup: Option<&str>) -> String {
        match backup {
            Some(backup) => phrase!(
                self,
                "storage.corrupt_state.backup",
                "Recovered from corrupt state.json (backup saved to {backup})",
                backup
            ),
            None => term!(
                self,
                "storage.corrupt_state",
                "Recovered from corrupt state.json"
            )
            .into(),
        }
    }

    pub fn storage_state_read(self, error: &str, backup: Option<&str>) -> String {
        match backup {
            Some(backup) => phrase!(
                self,
                "storage.state_read.backup",
                "state.json could not be read ({error}); the original was preserved as {backup} and settings were reset",
                error,
                backup
            ),
            None => phrase!(
                self,
                "storage.state_read",
                "state.json could not be read ({error}); settings were reset",
                error
            ),
        }
    }

    pub fn storage_legacy_backup(self, error: &str) -> String {
        phrase!(
            self,
            "storage.legacy_backup",
            "Could not back up legacy inline chats: {error}",
            error
        )
    }

    pub fn storage_duplicates(self, count: usize) -> String {
        phrase!(
            self,
            "storage.duplicates",
            "Preserved {count} duplicate conversation record(s); recovered copies were kept instead of overwritten",
            count
        )
    }

    pub fn storage_corrupt_chats(self, count: usize) -> String {
        phrase!(
            self,
            "storage.corrupt_chats",
            "Backed up {count} corrupt conversation file(s)",
            count
        )
    }

    pub fn storage_pending_secrets(self, error: &str) -> String {
        phrase!(
            self,
            "storage.pending_secrets",
            "Preserved unreadable secrets.pending.json as a backup: {error}",
            error
        )
    }

    pub fn shutdown_state_save_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "shutdown.state_save_failed",
            "Could not save changes during shutdown: {reason}",
            reason
        )
    }

    pub fn window_open_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "window.open_failed",
            "Could not open the main window: {reason}",
            reason
        )
    }

    pub fn window_bounds_save_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "window.bounds_save_failed",
            "Could not save the window position: {reason}",
            reason
        )
    }

    pub fn font_registration_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "font.registration_failed",
            "Could not load the bundled fonts: {reason}",
            reason
        )
    }

    pub fn edit_scope(self, all: bool) -> &'static str {
        if all {
            term!(self, "tool.edit.all", "Replace all matches")
        } else {
            term!(self, "tool.edit.unique", "Replace one unique match")
        }
    }

    pub fn provider_error(self, status: Option<u16>, detail: &str) -> String {
        match (status, detail.is_empty()) {
            (Some(status), false) => phrase!(
                self,
                "provider.error.status_detail",
                "Provider error ({status}): {detail}",
                status,
                detail
            ),
            (Some(status), true) => phrase!(
                self,
                "provider.error.status",
                "Provider error ({status})",
                status
            ),
            (None, false) => phrase!(
                self,
                "provider.error.detail",
                "Provider error: {detail}",
                detail
            ),
            (None, true) => term!(self, "provider.error", "Provider error").into(),
        }
    }

    pub fn stream_unexpected_finish(self, reason: &str) -> String {
        let reason = &reason[..reason
            .char_indices()
            .nth(80)
            .map_or(reason.len(), |(end, _)| end)];
        phrase!(
            self,
            "stream.unexpected_finish",
            "The provider stopped the response: {reason}",
            reason
        )
    }

    pub fn custom_context(self, chars: usize) -> String {
        phrase!(self, "custom.context", "Custom ({chars} chars)", chars)
    }

    pub fn toast_theme(self, name: &str) -> String {
        phrase!(self, "theme.changed", "Theme: {name}", name)
    }

    pub fn toast_effort(self, level: &str) -> String {
        phrase!(self, "effort.changed", "Reasoning effort: {level}", level)
    }

    pub fn toast_switch_model(self, model: &str) -> String {
        phrase!(
            self,
            "switch.changed",
            "Model for this chat: {model}",
            model
        )
    }

    pub fn toast_switch_reset(self, model: &str) -> String {
        phrase!(
            self,
            "switch.reset",
            "Restored default model: {model}",
            model
        )
    }

    pub fn usage_checked_ago(self, ago: &str) -> String {
        phrase!(self, "usage.checked_ago", "checked {ago}", ago)
    }

    pub fn usage_requests_count(self, count: u64) -> String {
        if count == 1 {
            phrase!(self, "usage.request_singular", "{count} request", count)
        } else {
            phrase!(self, "usage.request_plural", "{count} requests", count)
        }
    }

    pub fn usage_unpriced_requests(self, count: u64) -> String {
        if count == 1 {
            phrase!(
                self,
                "usage.unpriced.one",
                "{count} request without cost data",
                count
            )
        } else {
            phrase!(
                self,
                "usage.unpriced.other",
                "{count} requests without cost data",
                count
            )
        }
    }

    pub fn usage_day_detail(
        self,
        date: &str,
        requests: u32,
        tokens: &str,
        reported: &str,
        estimated: &str,
    ) -> String {
        if requests == 0 {
            let none = self.usage_no_requests_day();
            phrase!(self, "usage.day_empty", "{date} · {none}", date, none)
        } else {
            let reqs = self.usage_requests_count(u64::from(requests));
            phrase!(
                self,
                "usage.day_detail",
                "{date} · {reqs} · {tokens} tok · Reported {reported} · Est. {estimated}",
                date,
                reqs,
                tokens,
                reported,
                estimated
            )
        }
    }

    pub fn import_conflict_description(self, conflicts: usize) -> String {
        phrase!(
            self,
            "import.conflict_description",
            "{conflicts} incoming conversation(s) match existing IDs. A private backup is made first. Keep the newer local versions, or explicitly replace every match.",
            conflicts
        )
    }

    pub fn toast_skill_staged(self, name: &str) -> String {
        phrase!(
            self,
            "toast.skill_staged",
            "Skill added to next message: {name}",
            name
        )
    }

    pub fn remove_skill_tooltip(self, name: &str) -> String {
        phrase!(self, "composer.remove_skill", "Remove skill {name}", name)
    }

    pub fn toast_import_backup_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.import_backup_failed",
            "Import cancelled; the backup could not be written: {reason}",
            reason
        )
    }

    pub fn new_chat_hint(self) -> &'static str {
        #[cfg(target_os = "macos")]
        {
            term!(self, "chat.new_hint", "New chat · ⌘K")
        }
        #[cfg(not(target_os = "macos"))]
        {
            term!(self, "chat.new_hint", "New chat · Ctrl+K")
        }
    }

    pub fn settings_hint(self) -> &'static str {
        #[cfg(target_os = "macos")]
        {
            term!(self, "settings.hint", "Settings · ⌘,")
        }
        #[cfg(not(target_os = "macos"))]
        {
            term!(self, "settings.hint", "Settings · Ctrl+,")
        }
    }

    pub fn settings_shortcut_hint(self) -> &'static str {
        if cfg!(target_os = "macos") {
            "⌘,"
        } else {
            "Ctrl+,"
        }
    }

    pub fn settings_quick_overlay_conflict(self, hotkey: &str) -> String {
        phrase!(
            self,
            "settings.quick_overlay_conflict",
            "Could not register {hotkey} (already in use or blocked by OS).",
            hotkey
        )
    }

    pub fn welcome_title(self, name: &str) -> String {
        phrase!(
            self,
            "empty.greeting",
            "Hey {name}, what should we build today?",
            name
        )
    }

    pub(crate) fn timed_greeting(self, name: &str, hour: u32) -> String {
        match (hour, name.is_empty()) {
            (5..=11, true) => term!(self, "empty.morning", "Good morning").into(),
            (12..=17, true) => term!(self, "empty.afternoon", "Good afternoon").into(),
            (_, true) => term!(self, "empty.evening", "Good evening").into(),
            (5..=11, false) => phrase!(self, "empty.morning.named", "Good morning, {name}", name),
            (12..=17, false) => {
                phrase!(
                    self,
                    "empty.afternoon.named",
                    "Good afternoon, {name}",
                    name
                )
            }
            (_, false) => phrase!(self, "empty.evening.named", "Good evening, {name}", name),
        }
    }

    pub(crate) fn starter_label(self, pack: &str, id: &str, title: String) -> String {
        match self {
            Self::English => title,
            Self::DevTerms => format!("⟦starter.{pack}.{id}.label⟧"),
        }
    }

    pub fn phase(self, phase: AgentPhase) -> &'static str {
        match phase {
            AgentPhase::Thinking => self.thinking(),
            AgentPhase::Reasoning => term!(self, "phase.reasoning", "Reasoning"),
            AgentPhase::Writing => term!(self, "phase.writing", "Writing"),
            AgentPhase::Done => term!(self, "phase.done", "Done"),
        }
    }

    pub fn book_banner_status(self, title: &str, pages: usize, full_context: bool) -> String {
        if full_context {
            phrase!(
                self,
                "book.banner.full",
                "{title} · {pages} pages · Full book in context",
                title,
                pages
            )
        } else {
            phrase!(
                self,
                "book.banner.indexed",
                "{title} · {pages} pages · Indexed",
                title,
                pages
            )
        }
    }

    pub fn compacted_saved(self, tokens: usize) -> String {
        phrase!(self, "compacted.saved", "−{tokens} tokens", tokens)
    }

    pub fn toast_deleted(self, title: &str) -> String {
        phrase!(self, "chat.deleted", "Deleted “{title}”", title)
    }

    pub fn toast_compacted(self, tokens: usize) -> String {
        phrase!(
            self,
            "toast.compacted",
            "Compacted chat · freed ~{tokens} tokens",
            tokens
        )
    }

    pub fn toast_compact_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.compact_failed",
            "Compaction failed: {reason}",
            reason
        )
    }

    pub fn toast_imported_outcome(
        self,
        added: usize,
        replaced: usize,
        kept_local: usize,
    ) -> String {
        phrase!(
            self,
            "toast.imported_outcome",
            "Imported {added} new and {replaced} replaced conversations; kept {kept_local} newer/local match(es). Backup saved.",
            added,
            replaced,
            kept_local
        )
    }

    pub fn intro_models_available(self, n: usize) -> String {
        phrase!(self, "intro.models_available", "{n} models available", n)
    }

    pub fn chatgpt_connected_as(self, account: &str) -> String {
        phrase!(
            self,
            "chatgpt.connected_as",
            "Connected as {account}",
            account
        )
    }

    pub fn intro_step(self, step: usize) -> (&'static str, &'static str, &'static str) {
        match step {
            0 => (
                term!(self, "intro.welcome.chip", "Welcome"),
                term!(self, "intro.welcome.title", "Welcome to Utter"),
                term!(
                    self,
                    "intro.welcome.body",
                    "Choose a look and a name for your greeting. Your name stays on this device."
                ),
            ),
            1 => (
                term!(self, "intro.stream.chip", "How it works"),
                term!(self, "intro.stream.title", "Ask. Watch it think"),
                term!(
                    self,
                    "intro.stream.body",
                    "Answers stream in as they are written, with a live status of what the model is doing. Stop, regenerate, or edit any message."
                ),
            ),
            2 => (
                term!(self, "intro.tools.chip", "Tools"),
                term!(self, "intro.tools.title", "Tools when you need them"),
                term!(
                    self,
                    "intro.tools.body",
                    "Deep Think for harder problems, Agent Tools for files and shell, and / for skills like Book study and Compact."
                ),
            ),
            3 => (
                term!(self, "intro.provider.chip", "Provider"),
                term!(self, "intro.provider.title", "Providers"),
                term!(
                    self,
                    "intro.provider.body",
                    "Sign in with ChatGPT, choose a local model, or connect with an API key."
                ),
            ),
            _ => (
                term!(self, "intro.ready.chip", "All set"),
                term!(self, "intro.ready.title", "You’re all set"),
                term!(
                    self,
                    "intro.ready.body",
                    "A few keys to keep you moving. Everything else lives one click away in Settings."
                ),
            ),
        }
    }

    pub fn intro_tools(self) -> [(&'static str, &'static str, &'static str); 5] {
        [
            (
                "icons/atom.svg",
                self.deep_think(),
                term!(self, "intro.tool.reasoning", "Max reasoning"),
            ),
            (
                "icons/code.svg",
                term!(self, "intro.tool.agent", "Agent Tools"),
                term!(self, "intro.tool.agent.detail", "Files & shell"),
            ),
            (
                "icons/book-open.svg",
                term!(self, "intro.tool.book", "Book"),
                "/book",
            ),
            ("icons/compact.svg", self.compact_action_btn(), "/compact"),
            (
                "icons/paperclip.svg",
                term!(self, "intro.tool.attach", "Attach files"),
                term!(self, "intro.tool.attach.detail", "Drop anywhere"),
            ),
        ]
    }

    pub fn intro_shortcuts(self) -> [(&'static [&'static str], &'static str); 5] {
        let new_chat_keys: &'static [&'static str] = if cfg!(target_os = "macos") {
            &["⌘", "K"]
        } else {
            &["Ctrl", "K"]
        };
        [
            (&["Enter"], self.send()),
            (
                &["Shift", "Enter"],
                term!(self, "intro.shortcut.newline", "New line"),
            ),
            (new_chat_keys, self.new_chat()),
            (&["/"], term!(self, "intro.shortcut.commands", "Commands")),
            (
                &["Esc"],
                term!(self, "intro.shortcut.close", "Close panels"),
            ),
        ]
    }

    pub fn settings_clear_session(self, n: usize) -> String {
        phrase!(self, "settings.clear_session", "Clear session ({n})", n)
    }

    pub fn approval_from_chat(self, title: &str) -> String {
        phrase!(self, "approval.from_chat", "Chat: {title}", title)
    }

    pub fn approval_jump_to_chat(self) -> &'static str {
        term!(self, "approval.jump_to_chat", "Jump to chat")
    }

    pub fn approval_once_only_hint(self) -> &'static str {
        term!(
            self,
            "approval.once_only_hint",
            "Complex or guarded commands require one-time approval."
        )
    }

    pub fn show_all(self) -> &'static str {
        term!(self, "action.show_all", "Show all")
    }

    pub fn show_less(self) -> &'static str {
        term!(self, "action.show_less", "Show less")
    }

    pub fn save_file(self) -> &'static str {
        term!(self, "action.save", "Save")
    }

    pub fn find_no_matches(self) -> &'static str {
        term!(self, "find.no_matches", "No matching messages")
    }

    pub fn export_empty_chat(self) -> &'static str {
        term!(
            self,
            "header.export.empty_chat",
            "Send a message before exporting this chat."
        )
    }

    pub fn rule_effect_label(self, effect: crate::harness::Effect) -> &'static str {
        match effect {
            crate::harness::Effect::Allow => term!(self, "harness.effect.allow", "Allow"),
            crate::harness::Effect::Deny => term!(self, "harness.effect.deny", "Deny"),
            crate::harness::Effect::Ask => term!(self, "harness.effect.ask", "Ask"),
        }
    }

    pub fn settings_folder_offline(self) -> &'static str {
        term!(self, "settings.folder_offline", "offline")
    }

    pub fn settings_session_rules(self) -> &'static str {
        term!(self, "settings.session_rules", "Session rules")
    }

    pub fn toast_restore_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.restore_failed",
            "Could not restore backup: {reason}",
            reason
        )
    }

    pub fn toast_mcp_config_open_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.mcp_config_open_failed",
            "Could not open mcp.json: {reason}",
            reason
        )
    }

    pub fn mcp_status_verified(self, count: usize) -> String {
        phrase!(self, "mcp.status.verified", "Verified ({count})", count)
    }

    pub fn toast_backup_restored(self, name: &str) -> String {
        phrase!(
            self,
            "toast.backup_restored",
            "Restored backup for {name}",
            name
        )
    }

    pub fn toast_export_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.export_failed",
            "Export failed: {reason}",
            reason
        )
    }

    pub fn toast_code_saved(self, name: &str) -> String {
        phrase!(self, "toast.code_saved", "Saved {name}", name)
    }

    pub fn toast_code_save_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.code_save_failed",
            "Could not save the file: {reason}",
            reason
        )
    }

    pub fn toast_open_folder_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.open_folder_failed",
            "Could not open the folder: {reason}",
            reason
        )
    }

    pub(crate) fn toast_import_error(self, error: &crate::storage::ImportError) -> String {
        use crate::storage::{ImportError, MAX_IMPORT_BYTES};
        match error {
            ImportError::Read(reason) => phrase!(
                self,
                "import.error.read",
                "Could not read the import file: {reason}",
                reason
            ),
            ImportError::TooLarge => {
                let limit = MAX_IMPORT_BYTES / (1024 * 1024);
                phrase!(
                    self,
                    "import.error.size",
                    "Import failed: the file exceeds the {limit} MiB limit.",
                    limit
                )
            }
            ImportError::InvalidUtf8 => term!(
                self,
                "import.error.encoding",
                "Import failed: save the JSON file as UTF-8."
            )
            .into(),
            ImportError::InvalidJson { line, column } => {
                phrase!(
                    self,
                    "import.error.json",
                    "Invalid JSON at line {line}, column {column}.",
                    line,
                    column
                )
            }
            ImportError::InvalidFormat => term!(
                self,
                "import.error.format",
                "Import failed: choose an Utter export or a JSON array of conversations."
            )
            .into(),
            ImportError::Empty => term!(
                self,
                "import.error.empty",
                "The file contains no conversations to import."
            )
            .into(),
            ImportError::InvalidIds => term!(
                self,
                "import.error.ids",
                "Import failed: conversation IDs must be unique and not empty."
            )
            .into(),
        }
    }

    pub fn attachment_clipboard_image(self) -> &'static str {
        "Clipboard image"
    }

    pub fn attachment_progress(self, total: Option<usize>, completed: usize) -> String {
        match total {
            None => term!(
                self,
                "attachment.picker.waiting",
                "Waiting for file selection…"
            )
            .into(),
            Some(total) => phrase!(
                self,
                "attachment.preparing",
                "Preparing files… {completed}/{total}",
                completed,
                total
            ),
        }
    }

    pub fn attachment_remaining(self, remaining: usize, shortened: bool) -> String {
        if shortened {
            phrase!(
                self,
                "attachment.remaining.partial",
                "{remaining} characters left. Partial files include only the beginning.",
                remaining
            )
        } else {
            phrase!(
                self,
                "attachment.remaining",
                "Text capacity left: {remaining} characters",
                remaining
            )
        }
    }

    pub fn attachment_batch_error(
        self,
        failed: &[String],
        interrupted: bool,
        capacity_exceeded: bool,
    ) -> String {
        let stopped = if interrupted {
            term!(
                self,
                "attachment.batch.interrupted",
                "Preparation stopped. Reattach missing files."
            )
        } else {
            ""
        };
        if failed.is_empty() {
            return stopped.into();
        }
        let count = failed.len();
        let files = AttachmentNames {
            names: failed,
            unnamed: term!(self, "attachment.unnamed", "Unnamed file"),
        };
        let failure = if capacity_exceeded {
            phrase!(
                self,
                "attachment.batch.capacity",
                "Could not attach {count}: {files}. Text limit reached. Free space and reattach.",
                count,
                files
            )
        } else {
            phrase!(
                self,
                "attachment.batch.failed",
                "Could not attach {count}: {files}. Check the file type and contents, then reattach.",
                count,
                files
            )
        };
        if stopped.is_empty() {
            failure
        } else {
            format!("{stopped} {failure}")
        }
    }

    pub fn book_more_count(self, title: &str, extra: usize) -> String {
        phrase!(
            self,
            "book.more_count",
            "{title} (+{extra} more)",
            title,
            extra
        )
    }

    pub fn chars_short(self, chars: usize) -> String {
        let count_s = if chars >= 10_000 {
            format!("{:.1}k", chars as f32 / 1000.0)
        } else {
            chars.to_string()
        };
        phrase!(self, "chars.short", "{count_s} ch", count_s)
    }

    pub fn reasoning_effort_full_label(self, effort: &str) -> &'static str {
        match effort {
            "" | "auto" => self.reasoning_auto(),
            "minimal" => term!(self, "effort.full.minimal", "Minimal"),
            "low" => term!(self, "effort.full.low", "Low"),
            "medium" => term!(self, "effort.full.medium", "Medium"),
            "high" => term!(self, "effort.full.high", "High"),
            "xhigh" => term!(self, "effort.full.xhigh", "Extra High"),
            "max" => term!(self, "effort.full.max", "Max"),
            _ => term!(self, "effort.none", "None"),
        }
    }

    pub fn reasoning_effort_label(self, effort: &str) -> &'static str {
        match effort {
            "minimal" => term!(self, "effort.minimal", "Minimal"),
            "low" => self.reasoning_low(),
            "medium" => self.reasoning_med(),
            "high" => self.reasoning_high(),
            "xhigh" => term!(self, "effort.xhigh", "Extra high"),
            "max" => self.reasoning_max(),
            _ => term!(self, "effort.none", "None"),
        }
    }

    pub fn server_default(self, model: &str) -> String {
        if model.is_empty() {
            self.model_no_selection().into()
        } else {
            phrase!(self, "server.default", "{model} (automatic)", model)
        }
    }

    pub fn book_index_meta(self, pages: usize, chars: usize) -> String {
        phrase!(
            self,
            "book.index_meta",
            "{pages} pages · {chars} chars",
            pages,
            chars
        )
    }

    pub fn book_study_prompt(self, title: &str, start_p: usize, end_p: usize) -> String {
        format!(
            "Teach me \"{title}\" (pp. {start_p}–{end_p}) in depth with intuitive explanations and clear examples."
        )
    }

    pub fn book_quiz_prompt(self, title: &str, start_p: usize, end_p: usize) -> String {
        format!(
            "Quiz me on \"{title}\" (pp. {start_p}–{end_p}) with 5 sharp conceptual questions — wait for my answers first."
        )
    }

    pub fn page_range(self, start_p: usize, end_p: usize) -> String {
        if start_p == end_p {
            phrase!(self, "book.page", "p. {start_p}", start_p)
        } else {
            phrase!(self, "book.pages", "pp. {start_p}–{end_p}", start_p, end_p)
        }
    }

    pub fn find_matches(self, count: usize) -> String {
        if count == 1 {
            phrase!(self, "find.matches.one", "{count} match", count)
        } else {
            phrase!(self, "find.matches.other", "{count} matches", count)
        }
    }

    pub fn truncated_more_chars(self, count: usize) -> String {
        phrase!(
            self,
            "truncated.more_chars",
            "… [truncated, {count} more chars]",
            count
        )
    }

    pub fn truncated_more_lines(self, count: usize) -> String {
        phrase!(
            self,
            "truncated.more_lines",
            "… ({count} more lines)",
            count
        )
    }

    pub fn lines_and_bytes(self, lines: usize, bytes: usize) -> String {
        phrase!(
            self,
            "lines.and_bytes",
            "({lines} lines, {bytes} B)",
            lines,
            bytes
        )
    }

    pub fn more_chars_paren(self, extra: usize) -> String {
        phrase!(self, "more.chars_paren", "(+{extra} chars)", extra)
    }

    pub fn tab_close_shortcut_hint(self) -> &'static str {
        if cfg!(target_os = "macos") {
            "⌘W"
        } else {
            "Ctrl+W"
        }
    }

    pub fn toast_markdown_preview_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.markdown_preview_failed",
            "Could not open Markdown preview: {reason}",
            reason
        )
    }

    pub fn toast_reveal_file_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.reveal_file_failed",
            "Could not reveal in file explorer: {reason}",
            reason
        )
    }

    pub fn toast_open_terminal_failed(self, reason: &str) -> String {
        phrase!(
            self,
            "toast.open_terminal_failed",
            "Could not open terminal: {reason}",
            reason
        )
    }

    pub fn update_available_title(self, version: &str) -> String {
        phrase!(
            self,
            "update.available.title",
            "Update available: v{version}",
            version
        )
    }

    pub fn update_downloading_pct(self, percent: u8) -> String {
        phrase!(
            self,
            "update.downloading.pct",
            "Downloading update… {percent}%",
            percent
        )
    }

    pub fn update_downloading_mb(self, mb: &str) -> String {
        phrase!(
            self,
            "update.downloading.mb",
            "Downloading update… {mb} MB",
            mb
        )
    }

    pub fn update_check_failed_detail(self, reason: &str) -> String {
        phrase!(
            self,
            "update.check_failed",
            "Couldn’t check for updates: {reason}",
            reason
        )
    }

    pub fn update_failed_detail(self, reason: &str) -> String {
        phrase!(self, "update.failed", "Update failed: {reason}", reason)
    }

    pub fn motion_description(self, motion: crate::models::MotionMode) -> &'static str {
        match motion {
            crate::models::MotionMode::Full => term!(
                self,
                "motion.full.hint",
                "Full transitions, interactive effects, and ambient animation."
            ),
            crate::models::MotionMode::Balanced => term!(
                self,
                "motion.balanced.hint",
                "Shorter transitions and quieter visual effects."
            ),
            crate::models::MotionMode::None => term!(
                self,
                "motion.none.hint",
                "No animations or blinking. Changes appear instantly."
            ),
        }
    }
}

struct AttachmentNames<'a> {
    names: &'a [String],
    unnamed: &'static str,
}

impl fmt::Display for AttachmentNames<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, name) in self.names.iter().take(3).enumerate() {
            if index != 0 {
                f.write_str(", ")?;
            }
            let name = if name.is_empty() { self.unnamed } else { name };
            if let Some((end, _)) = name.char_indices().nth(48) {
                f.write_str(&name[..end])?;
                f.write_str("…")?;
            } else {
                f.write_str(name)?;
            }
        }
        if self.names.len() > 3 {
            write!(f, " (+{})", self.names.len() - 3)?;
        }
        Ok(())
    }
}

/// App-generated chat notices. Saved conversations keep a readable English
/// fallback; the UI renders this metadata in its current language.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Notice {
    BookIndexFailed,
    StreamUnfinishedTools,
    StreamMalformed,
    StreamIdleTimeout,
    ResponseUnreadable,
    StreamTokenLimit,
    StreamFiltered,
    StreamInterrupted,
    StreamEventTooLarge,
    RequestTooLarge,
    ConnectionTimeout,
    ProviderRequestFailed,
    ProviderKeyMissing,
    ProviderModelMissing,
    ChatGptSignInRequired,
    ChatGptPlanLimit,
    ChatGptNotEligible,
    CompletionTimeout,
    NoResponse,
    ResponseTooLarge,
    Stopped,
    ToolCancelled,
    UnexpectedFinish { reason: String },
    Provider { status: Option<u16>, detail: String },
}

impl Notice {
    pub fn render(&self, language: Language) -> Cow<'static, str> {
        let label = match self {
            Self::BookIndexFailed => language.book_index_failed(),
            Self::StreamUnfinishedTools => language.stream_unfinished_tools(),
            Self::StreamMalformed => language.stream_malformed(),
            Self::StreamIdleTimeout => language.stream_idle_timeout(),
            Self::ResponseUnreadable => language.response_unreadable(),
            Self::StreamTokenLimit => language.stream_token_limit(),
            Self::StreamFiltered => language.stream_filtered(),
            Self::StreamInterrupted => language.stream_interrupted(),
            Self::StreamEventTooLarge => language.stream_event_too_large(),
            Self::RequestTooLarge => language.request_too_large(),
            Self::ConnectionTimeout => language.connection_timeout(),
            Self::ProviderRequestFailed => language.provider_request_failed(),
            Self::ProviderKeyMissing => language.provider_key_missing(),
            Self::ProviderModelMissing => language.provider_model_missing(),
            Self::ChatGptSignInRequired => language.chatgpt_sign_in_required(),
            Self::ChatGptPlanLimit => language.chatgpt_plan_limit(),
            Self::ChatGptNotEligible => language.chatgpt_not_eligible(),
            Self::CompletionTimeout => language.completion_timeout(),
            Self::NoResponse => language.no_response(),
            Self::ResponseTooLarge => language.response_too_large(),
            Self::Stopped => language.status_stopped(),
            Self::ToolCancelled => language.harness_cancelled(),
            Self::UnexpectedFinish { reason } => {
                return language.stream_unexpected_finish(reason).into();
            }
            Self::Provider { status, detail } => {
                return language.provider_error(*status, detail).into();
            }
        };
        label.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devterms_identifies_the_same_field_without_changing_live_arguments() {
        let title = "Plan {count} · план";
        assert_eq!(
            Language::English.toast_deleted(title),
            "Deleted “Plan {count} · план”"
        );
        assert_eq!(
            Language::DevTerms.toast_deleted(title),
            "⟦chat.deleted · {title}=Plan {count} · план⟧"
        );
        assert_eq!(Language::English.find_matches(1), "1 match");
        assert_eq!(Language::English.find_matches(2), "2 matches");
        assert_eq!(
            Language::DevTerms.find_matches(1),
            "⟦find.matches.one · {count}=1⟧"
        );
        assert_eq!(
            Language::DevTerms.find_matches(2),
            "⟦find.matches.other · {count}=2⟧"
        );
    }

    #[test]
    fn custom_starter_keys_distinguish_packs() {
        let label = |pack| Language::DevTerms.starter_label(pack, "review", "Review".into());
        assert_ne!(label("custom"), label("development"));
    }

    #[test]
    fn local_context_tokens_key_preserves_formatted_value() {
        assert_eq!(
            Language::English.local_context_tokens("64.0k"),
            "Context window · 64.0k tokens"
        );
        let dev = Language::DevTerms.local_context_tokens("64.0k");
        assert!(dev.contains("provider.local.context_tokens"), "{dev}");
        assert!(dev.contains("64.0k"), "{dev}");
    }

    #[test]
    fn sidebar_chat_age_formats_compact_units_and_devterms() {
        assert_eq!(Language::English.sidebar_chat_age(0), "now");
        assert_eq!(Language::English.sidebar_chat_age(600), "10m");
        assert_eq!(Language::English.sidebar_chat_age(7_200), "2h");
        assert_eq!(Language::English.sidebar_chat_age(259_200), "3d");
        assert_eq!(Language::English.sidebar_chat_age(1_209_600), "2w");
        assert_eq!(Language::English.sidebar_chat_age(5_184_000), "2mo");
        assert_eq!(Language::English.sidebar_chat_age(31_536_000), "1y");
        assert_eq!(
            Language::DevTerms.sidebar_chat_age(600),
            "⟦sidebar.age.minutes · {minutes}=10⟧"
        );
    }
}
