#include <ibus.h>

typedef struct {
    gchar *preedit;
    gchar *commit;
    guint commit_count;
    guint candidate_count;
    guint page_size;
    guint cursor;
    gchar *page_two[2];
} State;

static void on_preedit(IBusInputContext *context, IBusText *text, guint cursor,
                       gboolean visible, State *state)
{
    (void)context;
    (void)cursor;
    g_free(state->preedit);
    state->preedit = g_strdup(visible ? ibus_text_get_text(text) : "");
}

static void on_commit(IBusInputContext *context, IBusText *text, State *state)
{
    (void)context;
    g_free(state->commit);
    state->commit = g_strdup(ibus_text_get_text(text));
    state->commit_count++;
}

static void on_table(IBusInputContext *context, IBusLookupTable *table,
                     gboolean visible, State *state)
{
    (void)context;
    state->candidate_count = visible ? ibus_lookup_table_get_number_of_candidates(table) : 0;
    state->page_size = ibus_lookup_table_get_page_size(table);
    state->cursor = ibus_lookup_table_get_cursor_pos(table);
    for (guint i = 0; i < G_N_ELEMENTS(state->page_two); ++i) {
        g_clear_pointer(&state->page_two[i], g_free);
        if (state->candidate_count > i + 2)
            state->page_two[i] = g_strdup(ibus_text_get_text(
                ibus_lookup_table_get_candidate(table, i + 2)));
    }
}

static void on_hide_table(IBusInputContext *context, State *state)
{
    (void)context;
    state->candidate_count = 0;
}

static void drain(void)
{
    while (g_main_context_iteration(NULL, FALSE)) {}
}

static void key(IBusInputContext *context, guint keyval, guint modifiers, gboolean expected)
{
    gboolean handled = ibus_input_context_process_key_event(context, keyval, 0, modifiers);
    if (handled != expected)
        g_error("key 0x%x with state 0x%x: expected handled=%d, got %d",
                keyval, modifiers, expected, handled);
    drain();
}

static void wait_for_engine(IBusInputContext *context)
{
    for (guint i = 0; i < 100; ++i) {
        IBusEngineDesc *desc = ibus_input_context_get_engine(context);
        if (desc != NULL && g_strcmp0(ibus_engine_desc_get_name(desc), "flower") == 0)
            return;
        g_usleep(50000);
    }
    g_error("IBus did not select the installed Flower engine");
}

static void wait_for_value(const guint *value, guint expected)
{
    for (guint i = 0; i < 100; ++i) {
        drain();
        if (*value == expected)
            return;
        g_usleep(20000);
    }
    g_assert_cmpuint(*value, ==, expected);
}

int main(void)
{
    ibus_init();
    IBusBus *bus = ibus_bus_new();
    g_assert_true(ibus_bus_is_connected(bus));
    IBusPanelService *panel = ibus_panel_service_new(ibus_bus_get_connection(bus));
    g_assert_cmpuint(ibus_bus_request_name(bus, IBUS_SERVICE_PANEL, 0), ==,
                     IBUS_BUS_REQUEST_NAME_REPLY_PRIMARY_OWNER);
    IBusInputContext *context = ibus_bus_create_input_context(bus, "flower-smoke-test");
    g_assert_nonnull(context);

    State state = { 0 };
    g_signal_connect(context, "update-preedit-text", G_CALLBACK(on_preedit), &state);
    g_signal_connect(context, "update-lookup-table", G_CALLBACK(on_table), &state);
    g_signal_connect(context, "hide-lookup-table", G_CALLBACK(on_hide_table), &state);
    g_signal_connect(context, "commit-text", G_CALLBACK(on_commit), &state);
    ibus_input_context_set_capabilities(context, IBUS_CAP_FOCUS | IBUS_CAP_PREEDIT_TEXT |
                                         IBUS_CAP_LOOKUP_TABLE);
    ibus_input_context_focus_in(context);
    ibus_input_context_set_engine(context, "flower");
    wait_for_engine(context);

    key(context, IBUS_KEY_n, IBUS_CONTROL_MASK, FALSE);
    key(context, IBUS_KEY_n, IBUS_RELEASE_MASK, FALSE);
    key(context, IBUS_KEY_s, 0, TRUE);
    key(context, IBUS_KEY_h, 0, TRUE);
    key(context, IBUS_KEY_i, 0, TRUE);
    g_assert_cmpstr(state.preedit, ==, "shi");
    g_assert_cmpuint(state.candidate_count, >=, 4);
    g_assert_cmpuint(state.page_size, ==, 2);
    g_assert_cmpuint(state.cursor, ==, 0);
    key(context, IBUS_KEY_Page_Down, 0, TRUE);
    g_assert_cmpuint(state.cursor, ==, 2);
    key(context, IBUS_KEY_2, 0, TRUE);
    g_assert_cmpstr(state.commit, ==, state.page_two[1]);
    g_assert_cmpstr(state.preedit, ==, "");
    g_assert_cmpuint(state.candidate_count, ==, 0);

    key(context, IBUS_KEY_s, 0, TRUE);
    key(context, IBUS_KEY_h, 0, TRUE);
    key(context, IBUS_KEY_i, 0, TRUE);
    ibus_panel_service_page_down(panel);
    wait_for_value(&state.cursor, 2);
    ibus_panel_service_candidate_clicked(panel, 0, 1, 0);
    wait_for_value(&state.commit_count, 2);
    g_assert_cmpstr(state.commit, ==, state.page_two[0]);

    key(context, IBUS_KEY_n, 0, TRUE);
    key(context, IBUS_KEY_Escape, 0, TRUE);
    g_assert_cmpstr(state.preedit, ==, "");
    key(context, IBUS_KEY_n, 0, TRUE);
    key(context, IBUS_KEY_BackSpace, 0, TRUE);
    g_assert_cmpstr(state.preedit, ==, "");
    key(context, IBUS_KEY_n, 0, TRUE);
    ibus_input_context_reset(context);
    key(context, IBUS_KEY_space, 0, FALSE);
    key(context, IBUS_KEY_n, 0, TRUE);
    ibus_input_context_focus_out(context);
    ibus_input_context_focus_in(context);
    key(context, IBUS_KEY_space, 0, FALSE);
    g_assert_cmpuint(state.commit_count, ==, 2);

    ibus_input_context_set_content_type(context, IBUS_INPUT_PURPOSE_PASSWORD, 0);
    key(context, IBUS_KEY_n, 0, FALSE);
    ibus_input_context_set_content_type(context, IBUS_INPUT_PURPOSE_FREE_FORM, 0);
    key(context, IBUS_KEY_n, 0, TRUE);
    key(context, IBUS_KEY_i, 0, TRUE);
    key(context, IBUS_KEY_h, 0, TRUE);
    key(context, IBUS_KEY_a, 0, TRUE);
    key(context, IBUS_KEY_o, 0, TRUE);
    key(context, IBUS_KEY_space, 0, TRUE);
    g_assert_cmpstr(state.commit, ==, "你好");
    g_assert_cmpuint(state.commit_count, ==, 3);
    g_assert_cmpstr(state.preedit, ==, "");

    key(context, IBUS_KEY_N, IBUS_LOCK_MASK, FALSE);
    key(context, IBUS_KEY_n, 0, TRUE);
    key(context, IBUS_KEY_i, 0, TRUE);
    key(context, IBUS_KEY_N, IBUS_LOCK_MASK, TRUE);
    g_assert_cmpstr(state.commit, ==, "niN");
    g_assert_cmpuint(state.commit_count, ==, 4);

    key(context, IBUS_KEY_s, 0, TRUE);
    key(context, IBUS_KEY_h, 0, TRUE);
    key(context, IBUS_KEY_i, 0, TRUE);
    key(context, IBUS_KEY_KP_Add, IBUS_SHIFT_MASK, FALSE);
    key(context, IBUS_KEY_KP_Add, 0, TRUE);
    g_assert_cmpuint(state.cursor, ==, 2);
    key(context, IBUS_KEY_2, IBUS_SHIFT_MASK, TRUE);
    g_assert_cmpstr(state.commit, ==, state.page_two[1]);
    g_assert_cmpuint(state.commit_count, ==, 5);

    // Exercise built-in sentence ranking and spelling through the panel's
    // fixed two-item pages, without a personal dictionary or model service.
    const char *sentence = "womenxuanzainalijianmian";
    for (const char *p = sentence; *p; ++p)
        key(context, (guint)*p, 0, TRUE);
    g_assert_cmpuint(state.cursor, ==, 0);
    ibus_panel_service_candidate_clicked(panel, 0, 1, 0);
    wait_for_value(&state.commit_count, 6);
    g_assert_cmpstr(state.commit, ==, "我们选在哪里见面");

    for (const char *p = "xexie"; *p; ++p)
        key(context, (guint)*p, 0, TRUE);
    key(context, IBUS_KEY_space, 0, TRUE);
    g_assert_cmpstr(state.commit, ==, "谢谢");
    g_assert_cmpuint(state.commit_count, ==, 7);
    g_assert_cmpstr(state.preedit, ==, "");

    // Esc cancels the spelling inside a field, while a host reset starts
    // the next field with a fresh opening quote, even when already idle.
    key(context, '\'', 0, TRUE);
    g_assert_cmpstr(state.commit, ==, "‘");
    key(context, IBUS_KEY_n, 0, TRUE);
    key(context, IBUS_KEY_Escape, 0, TRUE);
    key(context, '\'', 0, TRUE);
    g_assert_cmpstr(state.commit, ==, "’");
    key(context, '\'', 0, TRUE);
    ibus_input_context_reset(context);
    key(context, '\'', 0, TRUE);
    g_assert_cmpstr(state.commit, ==, "‘");
    ibus_input_context_focus_out(context);
    ibus_input_context_focus_in(context);
    key(context, '\'', 0, TRUE);
    g_assert_cmpstr(state.commit, ==, "‘");
    key(context, IBUS_KEY_n, 0, TRUE);
    ibus_input_context_set_content_type(context, IBUS_INPUT_PURPOSE_PIN, 0);
    key(context, '\'', 0, FALSE);
    ibus_input_context_set_content_type(context, IBUS_INPUT_PURPOSE_FREE_FORM, 0);
    key(context, IBUS_KEY_space, 0, FALSE);
    key(context, '\'', 0, TRUE);
    g_assert_cmpstr(state.commit, ==, "‘");
    g_assert_cmpuint(state.commit_count, ==, 13);

    // An additional letter or separator must not escape into the host.
    for (guint i = 0; i < 128; ++i)
        key(context, IBUS_KEY_z, 0, TRUE);
    g_assert_cmpuint(g_utf8_strlen(state.preedit, -1), ==, 128);
    key(context, IBUS_KEY_x, 0, TRUE);
    key(context, '\'', 0, TRUE);
    key(context, IBUS_KEY_x, IBUS_CONTROL_MASK, FALSE);
    g_assert_cmpuint(g_utf8_strlen(state.preedit, -1), ==, 128);
    key(context, IBUS_KEY_BackSpace, 0, TRUE);
    key(context, IBUS_KEY_x, 0, TRUE);
    g_assert_true(g_str_has_suffix(state.preedit, "zx"));
    key(context, IBUS_KEY_Escape, 0, TRUE);
    g_assert_cmpstr(state.preedit, ==, "");
    g_assert_cmpuint(state.commit_count, ==, 13);

    ibus_input_context_focus_out(context);
    g_free(state.preedit);
    g_free(state.commit);
    for (guint i = 0; i < G_N_ELEMENTS(state.page_two); ++i)
        g_free(state.page_two[i]);
    g_object_unref(context);
    g_object_unref(panel);
    g_object_unref(bus);
    g_print("IBus smoke test passed\n");
    return 0;
}
