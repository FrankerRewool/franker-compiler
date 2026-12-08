/* Pointer and call workload: an unbalanced binary search tree on heap
   nodes (inserts and lookups chase pointers), a singly linked list sorted
   by a recursive merge sort, qsort with a comparison function called
   through a pointer, and small non-inlinable helpers called through a
   table of function pointers. */
#include <stdio.h>
#include <stdlib.h>

struct node {
    unsigned key;
    unsigned count;
    struct node *left, *right;
};

static struct node *insert(struct node *t, unsigned key, struct node **pool) {
    struct node **p = &t;
    while (*p) {
        if (key == (*p)->key) {
            (*p)->count++;
            return t;
        }
        p = key < (*p)->key ? &(*p)->left : &(*p)->right;
    }
    struct node *n = (*pool)++;
    n->key = key, n->count = 1, n->left = n->right = 0;
    *p = n;
    return t;
}

static unsigned lookup(const struct node *t, unsigned key) {
    while (t && t->key != key) t = key < t->key ? t->left : t->right;
    return t ? t->count : 0;
}

struct item {
    struct item *next;
    unsigned v;
};

static struct item *merge(struct item *a, struct item *b) {
    struct item head, *t = &head;
    while (a && b) {
        if (a->v <= b->v) t->next = a, a = a->next;
        else t->next = b, b = b->next;
        t = t->next;
    }
    t->next = a ? a : b;
    return head.next;
}

static struct item *msort(struct item *l) {
    if (!l || !l->next) return l;
    struct item *slow = l, *fast = l->next;
    while (fast && fast->next) slow = slow->next, fast = fast->next->next;
    struct item *r = slow->next;
    slow->next = 0;
    return merge(msort(l), msort(r));
}

static int cmp(const void *a, const void *b) {
    unsigned x = *(const unsigned *)a, y = *(const unsigned *)b;
    return (x > y) - (x < y);
}

static unsigned f0(unsigned x) { return x * 3 + 1; }
static unsigned f1(unsigned x) { return x ^ (x >> 7); }
static unsigned f2(unsigned x) { return x + 0x9e3779b9u; }
static unsigned f3(unsigned x) { return (x << 3) | (x >> 29); }
static unsigned (*const volatile ops[4])(unsigned) = {f0, f1, f2, f3};

int main(void) {
    enum { NODES = 250000, ITEMS = 400000, SORT = 300000, CALLS = 10000000 };
    struct node *pool = malloc(sizeof(struct node) * NODES), *p = pool;
    struct node *t = 0;
    unsigned s = 1, found = 0;
    for (int i = 0; i < NODES; i++) {
        s = s * 1103515245u + 12345u;
        t = insert(t, (s >> 8) % 1000003u, &p);
    }
    for (int i = 0; i < NODES * 2; i++) {
        s = s * 1103515245u + 12345u;
        found += lookup(t, (s >> 8) % 1000003u);
    }
    struct item *items = malloc(sizeof(struct item) * ITEMS), *l = 0;
    for (int i = 0; i < ITEMS; i++) {
        s = s * 1103515245u + 12345u;
        items[i].v = s >> 4;
        items[i].next = l;
        l = &items[i];
    }
    l = msort(l);
    unsigned check = 0, last = 0, ordered = 1;
    for (struct item *q = l; q; q = q->next) {
        ordered &= q->v >= last;
        last = q->v;
        check = check * 31u + q->v;
    }
    unsigned *a = malloc(sizeof(unsigned) * SORT);
    for (int i = 0; i < SORT; i++) {
        s = s * 1103515245u + 12345u;
        a[i] = s;
    }
    qsort(a, SORT, sizeof(unsigned), cmp);
    unsigned x = 7;
    for (int i = 0; i < CALLS; i++) x = ops[i & 3](x);
    printf("%u %u %u %u %u %u\n", found, check, ordered, a[0], a[SORT / 2], x);
    free(pool);
    free(items);
    free(a);
    return 0;
}
