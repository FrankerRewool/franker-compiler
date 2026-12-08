// OUT: about to exit
// EXIT: 42
#include <stdio.h>
#include <stdlib.h>
int main(int argc, char **argv) {
    if (argc > 5) return 1;
    printf("about to %s\n", argv[0] ? "exit" : "?");
    exit(42);
}
