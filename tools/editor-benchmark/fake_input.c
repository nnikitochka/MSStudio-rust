/* Локальный ввод только в выделенный виртуальный compositor бенчмарка. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wayland-client.h>
#include "fake-input-client-protocol.h"

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version)
{
    if (version >= 4 && strcmp(interface, org_kde_kwin_fake_input_interface.name) == 0) {
        struct org_kde_kwin_fake_input **input = data;
        *input = wl_registry_bind(registry, name, &org_kde_kwin_fake_input_interface, 4);
    }
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
    (void)data;
    (void)registry;
    (void)name;
}

int main(void)
{
    const char *display = getenv("WAYLAND_DISPLAY");
    if (!getenv("MSSTUDIO_BENCH_ROOT") || !display || strcmp(display, "msstudio-bench") != 0)
        return 2;

    struct wl_display *connection = wl_display_connect(NULL);
    if (!connection)
        return 2;

    struct org_kde_kwin_fake_input *input = NULL;
    struct wl_registry *registry = wl_display_get_registry(connection);
    const struct wl_registry_listener listener = { global, global_remove };
    wl_registry_add_listener(registry, &listener, &input);
    if (wl_display_roundtrip(connection) < 0 || !input)
        return 2;

    org_kde_kwin_fake_input_authenticate(input, "MS Studio benchmark",
                                       "Input to isolated synthetic test window");
    char command;
    int a, b;
    while (scanf(" %c %d %d", &command, &a, &b) == 3) {
        switch (command) {
        case 'm':
            org_kde_kwin_fake_input_pointer_motion_absolute(input, wl_fixed_from_int(a),
                                                          wl_fixed_from_int(b));
            break;
        case 'k': org_kde_kwin_fake_input_keyboard_key(input, a, b); break;
        case 'b': org_kde_kwin_fake_input_button(input, a, b); break;
        case 'a': org_kde_kwin_fake_input_axis(input, a, wl_fixed_from_int(b)); break;
        default: return 2;
        }
        if (wl_display_roundtrip(connection) < 0)
            return 2;
        puts("OK");
        fflush(stdout);
    }

    wl_registry_destroy(registry);
    org_kde_kwin_fake_input_destroy(input);
    wl_display_disconnect(connection);
    return 0;
}
