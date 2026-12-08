/* Branchy integer workload: a bytecode interpreter (a `switch` on the
   opcode in a loop, a small operand stack, jumps) running a program that
   computes a checksum of the integers below a bound with nested loops and
   a modulo; then a state machine scanning generated text (character
   classes, counts of words, numbers and lines). */
#include <stdio.h>
#include <stdlib.h>

enum { PUSH, LOAD, STORE, ADD, SUB, MUL, MOD, XOR, SHR, JLT, JNZ, JMP, DUP, POP, HALT };

static long run(const int *code, long *vars) {
    long stack[64];
    int sp = 0, pc = 0;
    for (;;) {
        int op = code[pc++];
        switch (op) {
        case PUSH: stack[sp++] = code[pc++]; break;
        case LOAD: stack[sp++] = vars[code[pc++]]; break;
        case STORE: vars[code[pc++]] = stack[--sp]; break;
        case ADD: sp--, stack[sp - 1] += stack[sp]; break;
        case SUB: sp--, stack[sp - 1] -= stack[sp]; break;
        case MUL: sp--, stack[sp - 1] *= stack[sp]; break;
        case MOD: sp--, stack[sp - 1] %= stack[sp]; break;
        case XOR: sp--, stack[sp - 1] ^= stack[sp]; break;
        case SHR: sp--, stack[sp - 1] = (long)((unsigned long)stack[sp - 1] >> stack[sp]); break;
        case JLT: sp -= 2, pc = stack[sp] < stack[sp + 1] ? code[pc] : pc + 1; break;
        case JNZ: pc = stack[--sp] ? code[pc] : pc + 1; break;
        case JMP: pc = code[pc]; break;
        case DUP: stack[sp] = stack[sp - 1], sp++; break;
        case POP: sp--; break;
        case HALT: return stack[sp - 1];
        }
    }
}

int main(void) {
    /* v0 = i, v1 = j, v2 = acc, v3 = bound
       i = 0; acc = 0;
       L1: if (!(i < bound)) goto END
           j = 0
       L2: if (!(j < 8)) goto N
           acc = (acc * 31 + (i % 7) * j) ^ (acc >> 13)  (kept small by MOD)
           j = j + 1; goto L2
       N:  i = i + 1; goto L1
       END: push acc; halt */
    int code[] = {
        PUSH, 0, STORE, 0, PUSH, 0, STORE, 2,
        /* 8 L1 */ LOAD, 0, LOAD, 3, JLT, 16, JMP, 71,
        /* 16 */ PUSH, 0, STORE, 1,
        /* 20 L2 */ LOAD, 1, PUSH, 8, JLT, 28, JMP, 62,
        /* 28 */ LOAD, 2, PUSH, 31, MUL, LOAD, 0, PUSH, 7, MOD, LOAD, 1, MUL, ADD,
        /* 42 */ LOAD, 2, PUSH, 13, SHR, XOR, PUSH, 1000003, MOD, STORE, 2,
        /* 53 */ LOAD, 1, PUSH, 1, ADD, STORE, 1, JMP, 20,
        /* 62 N */ LOAD, 0, PUSH, 1, ADD, STORE, 0, JMP, 8,
        /* 71 END */ LOAD, 2, HALT,
    };
    long vars[4] = {0, 0, 0, 600000};
    long r = run(code, vars);

    enum { TEXT = 8 << 20 };
    char *t = malloc(TEXT);
    unsigned s = 99;
    for (int i = 0; i < TEXT; i++) {
        s = s * 1103515245u + 12345u;
        unsigned k = (s >> 16) % 40;
        t[i] = k < 26 ? (char)('a' + k) : k < 30 ? ' ' : k < 36 ? (char)('0' + k - 30) : k < 39 ? ',' : '\n';
    }
    long words = 0, numbers = 0, lines = 0, digits = 0;
    int state = 0; /* 0 space, 1 word, 2 number */
    for (int i = 0; i < TEXT; i++) {
        char c = t[i];
        if (c >= 'a' && c <= 'z') {
            if (state != 1) words++;
            state = 1;
        } else if (c >= '0' && c <= '9') {
            digits++;
            if (state == 0) numbers++, state = 2;
        } else {
            if (c == '\n') lines++;
            state = 0;
        }
    }
    printf("%ld %ld %ld %ld %ld\n", r, words, numbers, lines, digits);
    free(t);
    return 0;
}
