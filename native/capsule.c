#include <gtk/gtk.h>
#include <gtk4-layer-shell.h>

extern void jarvis_submit(const char *text);
extern void jarvis_poll(void);
extern void jarvis_audio_start(void);
extern void jarvis_watch_daemon(void);
extern void jarvis_audio_toggle(void);
extern void jarvis_reply_audio(gboolean enabled);
extern void jarvis_settings_load(void);
extern void jarvis_settings_save(const char *text);

static GtkWidget *window, *entry, *card, *answer, *status, *scope, *actions, *settings;
static GtkTextBuffer *config_buffer;
static GtkWidget *config_status, *mic, *source_list;
static guint64 pending;
static gboolean busy;
static guint animation_source;

static gboolean animate(gpointer data) {
    (void)data;
    if (!busy) {
        animation_source = 0;
        return G_SOURCE_REMOVE;
    }
    if (gtk_widget_get_visible(window)) gtk_widget_queue_draw(scope);
    return G_SOURCE_CONTINUE;
}
static double level;
static gboolean starting_settings;

void capsule_event(int kind, const char *text, guint64 id) {
    GtkTextBuffer *buffer;
    GtkTextIter end;
    switch (kind) {
    case 0:
        while (gtk_widget_get_first_child(source_list))
            gtk_box_remove(GTK_BOX(source_list), gtk_widget_get_first_child(source_list));
        gtk_widget_set_visible(source_list, FALSE);
        gtk_text_buffer_set_text(gtk_text_view_get_buffer(GTK_TEXT_VIEW(answer)), "", -1);
        gtk_widget_set_visible(card, FALSE);
        gtk_widget_set_visible(actions, FALSE);
        gtk_label_set_text(GTK_LABEL(status), "Thinking");
        busy = TRUE;
        if (!animation_source) animation_source = g_timeout_add(32, animate, NULL);
        break;
    case 1:
        gtk_widget_set_visible(card, TRUE);
        gtk_label_set_text(GTK_LABEL(status), "Responding");
        buffer = gtk_text_view_get_buffer(GTK_TEXT_VIEW(answer));
        gtk_text_buffer_get_end_iter(buffer, &end);
        gtk_text_buffer_insert(buffer, &end, text, -1);
        break;
    case 2:
    case 3:
    case 4:
        gtk_widget_set_visible(card, TRUE);
        gtk_text_buffer_set_text(gtk_text_view_get_buffer(GTK_TEXT_VIEW(answer)), text, -1);
        gtk_widget_set_visible(actions, kind == 3);
        pending = id;
        gtk_label_set_text(GTK_LABEL(status), kind == 3 ? "Confirmation required" :
            (kind == 4 ? "Request ended" : "JARVIS"));
        break;
    case 5:
        busy = FALSE;
        if (g_str_equal(gtk_label_get_text(GTK_LABEL(status)), "Responding") ||
            g_str_equal(gtk_label_get_text(GTK_LABEL(status)), "Thinking"))
            gtk_label_set_text(GTK_LABEL(status), "JARVIS");
        break;
    case 6:
        gtk_text_buffer_set_text(config_buffer, text, -1);
        break;
    case 7:
        gtk_label_set_text(GTK_LABEL(config_status), text);
        break;
    case 8:
        level = CLAMP(g_ascii_strtod(text, NULL), 0, 1);
        gtk_widget_queue_draw(scope);
        break;
    case 10:
        gtk_label_set_text(GTK_LABEL(status), text);
        break;
    case 14: {
        char **parts = g_strsplit(text, "\n", 2);
        if (parts[1] && (g_str_has_prefix(parts[0], "https://") || g_str_has_prefix(parts[0], "http://"))) {
            GtkWidget *link = gtk_link_button_new_with_label(parts[0], parts[1]);
            gtk_widget_set_halign(link, GTK_ALIGN_START);
            GtkWidget *label = gtk_button_get_child(GTK_BUTTON(link));
            if (GTK_IS_LABEL(label)) {
                gtk_label_set_ellipsize(GTK_LABEL(label), PANGO_ELLIPSIZE_END);
                gtk_label_set_max_width_chars(GTK_LABEL(label), 52);
            }
            gtk_box_append(GTK_BOX(source_list), link);
            gtk_widget_set_visible(source_list, TRUE);
            gtk_widget_set_visible(card, TRUE);
        }
        g_strfreev(parts);
        break;
    }
    case 13:
        g_application_quit(G_APPLICATION(gtk_window_get_application(GTK_WINDOW(window))));
        break;
    case 12:
        if (g_str_equal(text, "on")) {
            gtk_widget_add_css_class(mic, "mic-on");
            gtk_widget_set_tooltip_text(mic, "Microphone on. Click to mute.");
        } else {
            gtk_widget_remove_css_class(mic, "mic-on");
            gtk_widget_set_tooltip_text(mic, "Microphone off. Click to enable.");
        }
        break;
    case 11:
        gtk_editable_set_text(GTK_EDITABLE(entry), text);
        gtk_window_present(GTK_WINDOW(window));
        break;
    case 9:
        gtk_label_set_text(GTK_LABEL(status), text);
        gtk_window_present(GTK_WINDOW(window));
        break;
    }
}

static void draw_scope(GtkDrawingArea *area, cairo_t *cr, int width, int height, gpointer data) {
    (void)area;
    (void)data;
    double phase = g_get_monotonic_time() / 180000.0;
    for (int index = 0; index < 7; ++index) {
        double distance = ABS(index - 3) / 3.0;
        double energy = busy ? (1 + sin(phase + index * .85)) * 2.1 : 0;
        double length = 4 + (1 - distance) * (4 + energy + level * 13);
        double x = width / 2.0 + (index - 3) * 4.3;
        cairo_set_source_rgba(cr, .38 + distance * .29, .88 - distance * .24, 1, .96);
        cairo_set_line_width(cr, 2.25);
        cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
        cairo_move_to(cr, x, (height - length) / 2.0);
        cairo_line_to(cr, x, (height + length) / 2.0);
        cairo_stroke(cr);
    }
}

static gboolean poll_events(gpointer data) {
    (void)data;
    jarvis_poll();
    return G_SOURCE_REMOVE;
}

void capsule_wake(void) {
    g_idle_add(poll_events, NULL);
}

static void submit(GtkEntry *input, gpointer data) {
    (void)data;
    const char *text = gtk_editable_get_text(GTK_EDITABLE(input));
    if (*text) {
        jarvis_submit(text);
        gtk_editable_set_text(GTK_EDITABLE(input), "");
    }
}

static void confirm(GtkButton *button, gpointer data) {
    (void)button;
    (void)data;
    char *request = g_strdup_printf("/confirm %" G_GUINT64_FORMAT, pending);
    jarvis_submit(request);
    g_free(request);
}

static void dismiss(GtkButton *button, gpointer data) {
    (void)button;
    (void)data;
    jarvis_submit("/cancel");
}

static void toggle_reply_audio(GtkToggleButton *toggle, gpointer data) {
    (void)data;
    gboolean enabled = gtk_toggle_button_get_active(toggle);
    gtk_button_set_icon_name(GTK_BUTTON(toggle), enabled ? "audio-volume-high-symbolic" : "audio-volume-muted-symbolic");
    gtk_widget_set_tooltip_text(GTK_WIDGET(toggle), enabled ? "Speak replies: on" : "Speak replies: off");
    jarvis_reply_audio(enabled);
}

static void toggle_mic(GtkButton *button, gpointer data) {
    (void)button;
    (void)data;
    jarvis_audio_toggle();
}

static void stop(GtkButton *button, gpointer data) {
    (void)button;
    (void)data;
    jarvis_submit("/interrupt");
}

static void save(GtkButton *button, gpointer data) {
    (void)button;
    (void)data;
    GtkTextIter start, end;
    gtk_text_buffer_get_bounds(config_buffer, &start, &end);
    char *text = gtk_text_buffer_get_text(config_buffer, &start, &end, FALSE);
    jarvis_settings_save(text);
    g_free(text);
}

static gboolean hide_window(GtkWindow *target, gpointer data) {
    (void)data;
    gtk_widget_set_visible(GTK_WIDGET(target), FALSE);
    return TRUE;
}

static gboolean key_pressed(GtkEventControllerKey *controller, guint key, guint code, GdkModifierType mods, gpointer data) {
    (void)controller;
    (void)code;
    if ((mods & GDK_CONTROL_MASK) && key == GDK_KEY_q) {
        capsule_event(13, "", 0);
        return TRUE;
    }
    if (key != GDK_KEY_Escape) return FALSE;
    hide_window(GTK_WINDOW(data), NULL);
    return TRUE;
}

static void open_settings(GtkButton *button, gpointer data) {
    (void)button;
    (void)data;
    jarvis_settings_load();
    gtk_window_present(GTK_WINDOW(settings));
}

static void quit(GtkButton *button, gpointer data) {
    (void)button;
    (void)data;
    capsule_event(13, "", 0);
}

static GtkWidget *button(const char *label, const char *tooltip, GCallback callback) {
    GtkWidget *widget = gtk_button_new_with_label(label);
    gtk_widget_set_tooltip_text(widget, tooltip);
    g_signal_connect(widget, "clicked", callback, NULL);
    return widget;
}

static void activate(GtkApplication *app, gpointer data) {
    (void)data;
    if (window) {
        if (starting_settings) { open_settings(NULL, NULL); return; }
        gtk_window_present(GTK_WINDOW(window));
        gtk_widget_grab_focus(entry);
        return;
    }
    if (!gtk_layer_is_supported()) {
        g_printerr("JARVIS requires Wayland with layer-shell support.\n");
        g_application_quit(G_APPLICATION(app));
        return;
    }
    GtkCssProvider *css = gtk_css_provider_new();
    gtk_css_provider_load_from_string(css,
        "window.capsule {background:transparent;}"
        ".shell {background:#101724;color:#f1f5ff;border:1px solid #495b7a;border-radius:29px;padding:13px 16px;}"
        ".brand {color:#a8b9d7;font-size:11px;font-weight:800;letter-spacing:1.8px;}"
        ".shell entry {background:#182234;color:#eef6ff;border:1px solid #303f58;border-radius:18px;padding:5px 12px;}"
        ".shell button {background:#202d43;color:#cfdef8;border:0;border-radius:17px;min-width:30px;}"
        ".shell button:hover {background:#334968;}"
        ".shell button:checked {color:#81f0df;background:#193740;}"
        ".shell button.mic-on {color:#81f0df;background:#193740;}"
        ".result {background:#151f30;border:1px solid #2d3b53;border-radius:17px;padding:12px;}"
        ".result textview,.result text {background:transparent;color:#e7effd;}"
        ".settings {padding:20px;}"
        ".settings textview {font-family:monospace;}");
    gtk_style_context_add_provider_for_display(gdk_display_get_default(), GTK_STYLE_PROVIDER(css),
        GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
    g_object_unref(css);
    window = gtk_application_window_new(app);
    gtk_window_set_title(GTK_WINDOW(window), "JARVIS");
    gtk_window_set_default_size(GTK_WINDOW(window), 590, -1);
    gtk_widget_add_css_class(window, "capsule");
    gtk_layer_init_for_window(GTK_WINDOW(window));
    gtk_layer_set_namespace(GTK_WINDOW(window), "jarvis");
    gtk_layer_set_layer(GTK_WINDOW(window), GTK_LAYER_SHELL_LAYER_OVERLAY);
    gtk_layer_set_anchor(GTK_WINDOW(window), GTK_LAYER_SHELL_EDGE_BOTTOM, TRUE);
    gtk_layer_set_margin(GTK_WINDOW(window), GTK_LAYER_SHELL_EDGE_BOTTOM, 70);
    gtk_layer_set_keyboard_mode(GTK_WINDOW(window), GTK_LAYER_SHELL_KEYBOARD_MODE_ON_DEMAND);
    g_signal_connect(window, "close-request", G_CALLBACK(hide_window), NULL);
    GtkEventController *keys = gtk_event_controller_key_new();
    g_signal_connect(keys, "key-pressed", G_CALLBACK(key_pressed), window);
    gtk_widget_add_controller(window, keys);
    GtkWidget *shell = gtk_box_new(GTK_ORIENTATION_VERTICAL, 9);
    gtk_widget_add_css_class(shell, "shell");
    gtk_window_set_child(GTK_WINDOW(window), shell);
    GtkWidget *bar = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 9);
    gtk_box_append(GTK_BOX(shell), bar);
    scope = gtk_drawing_area_new();
    gtk_widget_set_size_request(scope, 38, 30);
    gtk_drawing_area_set_draw_func(GTK_DRAWING_AREA(scope), draw_scope, NULL, NULL);
    gtk_box_append(GTK_BOX(bar), scope);
    entry = gtk_entry_new();
    gtk_entry_set_placeholder_text(GTK_ENTRY(entry), "Ask JARVIS");
    gtk_widget_set_hexpand(entry, TRUE);
    g_signal_connect(entry, "activate", G_CALLBACK(submit), NULL);
    gtk_box_append(GTK_BOX(bar), entry);
    mic = gtk_button_new_from_icon_name("audio-input-microphone-symbolic");
    gtk_widget_set_tooltip_text(mic, "Microphone off. Click to enable.");
    g_signal_connect(mic, "clicked", G_CALLBACK(toggle_mic), NULL);
    gtk_box_append(GTK_BOX(bar), mic);
    GtkWidget *speak = gtk_toggle_button_new();
    gtk_button_set_icon_name(GTK_BUTTON(speak), "audio-volume-muted-symbolic");
    gtk_widget_set_tooltip_text(speak, "Speak replies: off");
    gtk_accessible_update_property(GTK_ACCESSIBLE(speak), GTK_ACCESSIBLE_PROPERTY_LABEL, "Speak replies", -1);
    g_signal_connect(speak, "toggled", G_CALLBACK(toggle_reply_audio), NULL);
    gtk_box_append(GTK_BOX(bar), speak);
    gtk_box_append(GTK_BOX(bar), button("■", "Interrupt", G_CALLBACK(stop)));
    gtk_box_append(GTK_BOX(bar), button("⚙", "Settings", G_CALLBACK(open_settings)));
    status = gtk_label_new("JARVIS");
    gtk_widget_add_css_class(status, "brand");
    gtk_widget_set_halign(status, GTK_ALIGN_START);
    gtk_widget_set_margin_start(status, 9);
    gtk_box_append(GTK_BOX(shell), status);
    card = gtk_box_new(GTK_ORIENTATION_VERTICAL, 9);
    gtk_widget_add_css_class(card, "result");
    gtk_box_append(GTK_BOX(shell), card);
    GtkWidget *scroll = gtk_scrolled_window_new();
    gtk_scrolled_window_set_propagate_natural_height(GTK_SCROLLED_WINDOW(scroll), TRUE);
    gtk_scrolled_window_set_max_content_height(GTK_SCROLLED_WINDOW(scroll), 340);
    gtk_box_append(GTK_BOX(card), scroll);
    answer = gtk_text_view_new();
    gtk_text_view_set_editable(GTK_TEXT_VIEW(answer), FALSE);
    gtk_text_view_set_cursor_visible(GTK_TEXT_VIEW(answer), FALSE);
    gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(answer), GTK_WRAP_WORD_CHAR);
    gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(scroll), answer);
    source_list = gtk_box_new(GTK_ORIENTATION_VERTICAL, 4);
    gtk_box_append(GTK_BOX(card), source_list);
    gtk_widget_set_visible(source_list, FALSE);
    actions = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    gtk_box_append(GTK_BOX(card), actions);
    gtk_box_append(GTK_BOX(actions), button("Confirm", "Run the displayed action", G_CALLBACK(confirm)));
    gtk_box_append(GTK_BOX(actions), button("Dismiss", "Discard the action", G_CALLBACK(dismiss)));
    gtk_widget_set_visible(card, FALSE);
    settings = gtk_application_window_new(app);
    gtk_window_set_title(GTK_WINDOW(settings), "JARVIS Settings");
    gtk_window_set_default_size(GTK_WINDOW(settings), 640, 560);
    g_signal_connect(settings, "close-request", G_CALLBACK(hide_window), NULL);
    GtkWidget *layout = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    gtk_widget_add_css_class(layout, "settings");
    gtk_window_set_child(GTK_WINDOW(settings), layout);
    GtkWidget *heading = gtk_label_new("JARVIS Settings");
    gtk_widget_add_css_class(heading, "title-1");
    gtk_widget_set_halign(heading, GTK_ALIGN_START);
    gtk_box_append(GTK_BOX(layout), heading);
    scroll = gtk_scrolled_window_new();
    gtk_widget_set_vexpand(scroll, TRUE);
    gtk_box_append(GTK_BOX(layout), scroll);
    GtkWidget *editor = gtk_text_view_new();
    config_buffer = gtk_text_view_get_buffer(GTK_TEXT_VIEW(editor));
    gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(scroll), editor);
    config_status = gtk_label_new("");
    gtk_label_set_wrap(GTK_LABEL(config_status), TRUE);
    gtk_box_append(GTK_BOX(layout), config_status);
    gtk_box_append(GTK_BOX(layout), button("Save settings", "Validate and save", G_CALLBACK(save)));
    gtk_box_append(GTK_BOX(layout), button("Quit JARVIS", "Close the capsule and settings", G_CALLBACK(quit)));
    jarvis_watch_daemon();
    jarvis_audio_start();
    if (starting_settings) open_settings(NULL, NULL);
    else {
        gtk_window_present(GTK_WINDOW(window));
        gtk_widget_grab_focus(entry);
    }
}

static int command_line(GApplication *app, GApplicationCommandLine *request, gpointer data) {
    (void)data;
    char **arguments = g_application_command_line_get_arguments(request, NULL);
    starting_settings = g_strcmp0(arguments[1], "settings") == 0;
    g_strfreev(arguments);
    g_application_activate(app);
    return window ? 0 : 1;
}

int capsule_main(gboolean settings_first) {
    GtkApplication *app = gtk_application_new("local.jarvis.Assistant", G_APPLICATION_HANDLES_COMMAND_LINE);
    g_signal_connect(app, "activate", G_CALLBACK(activate), NULL);
    g_signal_connect(app, "command-line", G_CALLBACK(command_line), NULL);
    char *arguments[] = {"jarvis", settings_first ? "settings" : "ui", NULL};
    int status_code = g_application_run(G_APPLICATION(app), 2, arguments);
    g_object_unref(app);
    return status_code;
}
