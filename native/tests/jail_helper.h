/* The helper program inside test_jail: `test_jail __helper OP ARGS` does one system call's worth
 * of work as the jailed command, and its exit code tells the runner what happened. */
#ifndef RCN_JAIL_HELPER_H
#define RCN_JAIL_HELPER_H

enum { WORKED = 0, REFUSED = 1, BROKEN = 2 };

/* argv[1] is "__helper", argv[2] the operation, argv[3] and argv[4] its arguments. */
int helper_main(int argc, char **argv);

#endif
