#include "quill_rt.h"
#include <stdio.h>
#include <stdlib.h>

/* RT-01: deeply nested generated-code drop shape (struct Node { child: [Node] }). */
typedef struct Node { QArr *child; } Node;

static void node_drop(void *p) { q_arr_release(((Node *)p)->child); }
static void *node_retain(void *p) {
    Node *n = (Node *)p;
    n->child = q_arr_retain(n->child);
    return p;
}

int main(int argc, char **argv) {
    int64_t depth = argc > 1 ? atoll(argv[1]) : 200000;
    Node n = { q_arr_new((int64_t)sizeof(Node), QK_PLAIN) };
    q_arr_set_hooks(n.child, node_drop, node_retain);
    for (int64_t i = 0; i < depth; i++) {
        QArr *arr = q_arr_new((int64_t)sizeof(Node), QK_PLAIN);
        q_arr_set_hooks(arr, node_drop, node_retain);
        Node vp = n;
        node_retain(&vp);
        q_arr_push_raw(arr, &vp);
        Node next = { arr };
        node_drop(&n);
        n = next;
    }
    node_drop(&n);
    puts("RT01 PASS: deep array/struct release completed");
    return 0;
}
