// Blocks and XPC object ownership stay here. Each direction uses native XPC
// replies so an interrupted session fails every outstanding call exactly once.
#include <Security/SecTask.h>
#include <xpc/xpc.h>

#ifdef LB_XPC_TEST
#define LB_HARNESS_SERVICE "group.app.lockbook.harness.test"
#define LB_CLIENT "app.lockbook.harness-test"
#else
#define LB_CLIENT "app.lockbook"
#define LB_HARNESS_SERVICE "group.app.lockbook.harness"
#endif
extern void *lb_accept(xpc_session_t);
extern bool lb_incoming(void *, const void *, size_t, xpc_object_t);
extern void lb_cancelled(void *);
extern void lb_response(void *, const void *, size_t);

bool lb_sandboxed(void) {
    SecTaskRef task = SecTaskCreateFromSelf(NULL);
    if (!task) return true;
    CFErrorRef error = NULL;
    CFTypeRef value = SecTaskCopyValueForEntitlement(task, CFSTR("com.apple.security.app-sandbox"), &error);
    bool sandbox = error || (value && CFEqual(value, kCFBooleanTrue));
    if (error) CFRelease(error);
    if (value) CFRelease(value);
    CFRelease(task);
    return sandbox;
}

#define SESSION API_AVAILABLE(macos(26.0))

static void receive(xpc_session_t peer, void *inbox) SESSION {
    xpc_session_set_incoming_message_handler(peer, ^(xpc_object_t message) {
        size_t n = 0;
        const void *data = xpc_dictionary_get_data(message, "data", &n);
        xpc_object_t reply = xpc_dictionary_create_reply(message);
        if (!reply || !lb_incoming(inbox, data, n, reply)) xpc_session_cancel(peer);
    });
    xpc_session_set_cancel_handler(peer, ^(xpc_rich_error_t error) {
        (void)error;
        lb_cancelled(inbox);
    });
}

xpc_session_t lb_connect(void *inbox) {
    if (__builtin_available(macOS 26.0, *)) {
        // Same Team ID plus the exact signing identifier. This also supports
        // Apple's re-signing of App Store and TestFlight builds.
        xpc_peer_requirement_t requirement =
            xpc_peer_requirement_create_team_identity("app.lockbook.cli", NULL);
        if (requirement) {
            xpc_session_t peer = xpc_session_create_mach_service(
                LB_HARNESS_SERVICE, NULL, XPC_SESSION_CREATE_INACTIVE, NULL);
            if (peer) xpc_session_set_peer_requirement(peer, requirement);
            xpc_release(requirement);
            if (peer) {
                receive(peer, inbox);
                if (xpc_session_activate(peer, NULL)) return peer;
                xpc_release(peer);
                return NULL;
            }
        }
    }
    lb_cancelled(inbox);
    return NULL;
}

#ifdef LB_SERVICE
bool lb_listen(void) {
    if (__builtin_available(macOS 26.0, *)) {
        xpc_peer_requirement_t requirement = xpc_peer_requirement_create_team_identity(LB_CLIENT, NULL);
        if (!requirement) return false;
        xpc_listener_t listener = xpc_listener_create(LB_HARNESS_SERVICE, NULL,
            XPC_LISTENER_CREATE_INACTIVE | XPC_LISTENER_CREATE_FORCE_MACH,
            ^(xpc_session_t peer) {
                // The listener retains the requirement. Accepted sessions do not inherit it.
                xpc_session_set_peer_requirement(peer, requirement);
                receive(peer, lb_accept(xpc_retain(peer)));
            }, NULL);
        if (listener) xpc_listener_set_peer_requirement(listener, requirement);
        xpc_release(requirement);
        // The listener lives for the lifetime of the launch agent.
        return listener && xpc_listener_activate(listener, NULL);
    }
    return false;
}

#endif
void lb_call(xpc_session_t peer, const void *data, size_t n, void *context) SESSION {
    xpc_object_t message = xpc_dictionary_create_empty();
    xpc_dictionary_set_data(message, "data", data, n);
    xpc_session_send_message_with_reply_async(peer, message, ^(xpc_object_t reply, xpc_rich_error_t error) {
        (void)error;
        size_t size = 0;
        const void *bytes = reply ? xpc_dictionary_get_data(reply, "data", &size) : NULL;
        lb_response(context, bytes, size);
    });
    xpc_release(message);
}

void lb_reply(xpc_session_t peer, xpc_object_t reply, const void *data, size_t n) SESSION {
    xpc_dictionary_set_data(reply, "data", data, n);
    xpc_rich_error_t error = xpc_session_send_message(peer, reply);
    if (error) xpc_release(error);
}

void lb_cancel(xpc_session_t peer) SESSION { xpc_session_cancel(peer); }

void lb_close(xpc_session_t peer) SESSION {
    xpc_session_cancel(peer);
    xpc_release(peer);
}
