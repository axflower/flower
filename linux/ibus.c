#include <ibus.h>

#define FLOWER_BUS_NAME "org.freedesktop.IBus.Flower"
#define FLOWER_ENGINE_NAME "flower"

typedef struct FlowerSession FlowerSession;
extern FlowerSession *flower_ibus_session_new(void);
extern void flower_ibus_session_free(FlowerSession *session);
extern int flower_ibus_key(FlowerSession *session, IBusEngine *engine,
                           guint keyval, guint state);
extern void flower_ibus_reset(FlowerSession *session, IBusEngine *engine);
extern void flower_ibus_select(FlowerSession *session, IBusEngine *engine,
                               guint index_in_page);

typedef struct {
    IBusEngine parent;
    FlowerSession *session;
    gboolean blocked;
    gboolean focused;
    gboolean enabled;
} FlowerEngine;

typedef struct {
    IBusEngineClass parent;
} FlowerEngineClass;

G_DEFINE_TYPE(FlowerEngine, flower_engine, IBUS_TYPE_ENGINE)

static gboolean process_key(IBusEngine *engine, guint keyval, guint keycode,
                            guint state)
{
    FlowerEngine *self = (FlowerEngine *)engine;
    (void)keycode;
    if (self->blocked || !self->enabled || !self->focused)
        return FALSE;
    return flower_ibus_key(self->session, engine, keyval, state);
}

static void reset(IBusEngine *engine)
{
    // A context boundary also clears idle state such as paired quotes.
    flower_ibus_reset(((FlowerEngine *)engine)->session, engine);
}

static void focus_in(IBusEngine *engine)
{
    ((FlowerEngine *)engine)->focused = TRUE;
}

static void focus_out(IBusEngine *engine)
{
    ((FlowerEngine *)engine)->focused = FALSE;
    reset(engine);
}

static void enable(IBusEngine *engine)
{
    ((FlowerEngine *)engine)->enabled = TRUE;
}

static void disable(IBusEngine *engine)
{
    ((FlowerEngine *)engine)->enabled = FALSE;
    reset(engine);
}

static void page_up(IBusEngine *engine)
{
    process_key(engine, IBUS_KEY_Page_Up, 0, 0);
}

static void page_down(IBusEngine *engine)
{
    process_key(engine, IBUS_KEY_Page_Down, 0, 0);
}

static void cursor_up(IBusEngine *engine)
{
    process_key(engine, IBUS_KEY_Up, 0, 0);
}

static void cursor_down(IBusEngine *engine)
{
    process_key(engine, IBUS_KEY_Down, 0, 0);
}

static void candidate_clicked(IBusEngine *engine, guint index, guint button,
                              guint state)
{
    FlowerEngine *self = (FlowerEngine *)engine;
    (void)state;
    // IBus panel indexes are relative to the currently displayed page.
    if (!self->blocked && self->enabled && self->focused && button == 1)
        flower_ibus_select(self->session, engine, index);
}

static void set_content_type(IBusEngine *engine, guint purpose, guint hints)
{
    FlowerEngine *self = (FlowerEngine *)engine;
    (void)hints;
    self->blocked = purpose == IBUS_INPUT_PURPOSE_PASSWORD ||
                    purpose == IBUS_INPUT_PURPOSE_PIN;
    if (self->blocked)
        reset(engine);
}

static void destroy(IBusObject *object)
{
    FlowerEngine *self = (FlowerEngine *)object;
    flower_ibus_session_free(self->session);
    self->session = NULL;
    IBUS_OBJECT_CLASS(flower_engine_parent_class)->destroy(object);
}

static void flower_engine_class_init(FlowerEngineClass *klass)
{
    IBusEngineClass *engine = IBUS_ENGINE_CLASS(klass);
    IBUS_OBJECT_CLASS(klass)->destroy = destroy;
    engine->process_key_event = process_key;
    engine->focus_in = focus_in;
    engine->focus_out = focus_out;
    engine->reset = reset;
    engine->enable = enable;
    engine->disable = disable;
    engine->set_content_type = set_content_type;
    engine->page_up = page_up;
    engine->page_down = page_down;
    engine->cursor_up = cursor_up;
    engine->cursor_down = cursor_down;
    engine->candidate_clicked = candidate_clicked;
}

static void flower_engine_init(FlowerEngine *self)
{
    self->session = flower_ibus_session_new();
}

void flower_ibus_publish(IBusEngine *engine, const char *preedit,
                         guint preedit_cursor,
                         const char *const *candidates, guint count,
                         guint page_size, guint cursor, const char *commit)
{
    IBusText *text = ibus_text_new_from_string(preedit);
    guint length = (guint)g_utf8_strlen(preedit, -1);
    if (length != 0)
        ibus_text_append_attribute(text, IBUS_ATTR_TYPE_UNDERLINE,
                                   IBUS_ATTR_UNDERLINE_SINGLE, 0, length);
    // libibus consumes the floating references passed to these calls.
    ibus_engine_update_preedit_text_with_mode(engine, text, preedit_cursor, length != 0,
                                             IBUS_ENGINE_PREEDIT_CLEAR);
    if (count != 0) {
        IBusLookupTable *table = ibus_lookup_table_new(page_size, cursor, TRUE, FALSE);
        for (guint i = 0; i < page_size; ++i) {
            const char label[] = { (char)('1' + i), '\0' };
            ibus_lookup_table_append_label(table, ibus_text_new_from_string(label));
        }
        for (guint i = 0; i < count; ++i)
            ibus_lookup_table_append_candidate(table, ibus_text_new_from_string(candidates[i]));
        ibus_engine_update_lookup_table(engine, table, TRUE);
    } else {
        ibus_engine_hide_lookup_table(engine);
    }
    if (commit != NULL)
        ibus_engine_commit_text(engine, ibus_text_new_from_string(commit));
}

static void bus_disconnected(IBusBus *bus, gpointer data)
{
    (void)bus;
    (void)data;
    ibus_quit();
}

int flower_ibus_run(void)
{
    ibus_init();
    IBusBus *bus = ibus_bus_new();
    if (!ibus_bus_is_connected(bus)) {
        g_printerr("Flower: could not connect to the IBus daemon.\n");
        g_object_unref(bus);
        return 1;
    }
    IBusFactory *factory = ibus_factory_new(ibus_bus_get_connection(bus));
    ibus_factory_add_engine(factory, FLOWER_ENGINE_NAME, flower_engine_get_type());
    g_signal_connect(bus, "disconnected", G_CALLBACK(bus_disconnected), NULL);

    guint reply = ibus_bus_request_name(bus, FLOWER_BUS_NAME, IBUS_BUS_NAME_FLAG_DO_NOT_QUEUE);
    gboolean ready = reply == IBUS_BUS_REQUEST_NAME_REPLY_PRIMARY_OWNER;
    if (ready)
        ibus_main();
    else
        g_printerr("Flower: could not register %s on IBus (reply %u).\n", FLOWER_BUS_NAME, reply);

    g_object_unref(factory);
    g_object_unref(bus);
    return ready ? 0 : 1;
}
