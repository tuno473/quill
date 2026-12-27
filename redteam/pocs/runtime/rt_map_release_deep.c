#include "quill_rt.h"
#include <stdio.h>
#include <stdlib.h>

/* Mirrors a generated drop/retain hook pair for a struct whose only
   recursive field is a map value: struct Node { child: Map[int, Node] } */
typedef struct Node { QMap *child; } Node;

static void node_drop(void *p) {
    q_map_release(((Node *)p)->child);
}
static void *node_retain(void *p) {
    Node *n = (Node *)p;
    n->child = q_map_retain(n->child);
    return p;
}
static QMap *new_map(void) {
    QMap *m = q_map_new2(sizeof(int64_t), sizeof(Node), QK_PLAIN, QK_PLAIN);
    q_map_set_hooks(m, node_drop, node_retain);
    return m;
}

int main(int argc, char **argv) {
    int64_t depth = argc > 1 ? atoll(argv[1]) : 200000;
    Node n = { new_map() };
    for (int64_t i = 0; i < depth; i++) {
        QMap *m = new_map();
        Node vp = n;
        node_retain(&vp);
        int64_t key = 0;
        q_map_set_raw(m, &key, &vp);
        Node next = { m };
        node_drop(&n);
        n = next;
    }
    printf("built %lld\n", (long long)depth);
    fflush(stdout);
    node_drop(&n);
    printf("freed\n");
    return 0;
}
