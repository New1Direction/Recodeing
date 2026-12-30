/* Tests for the booth, continued: servers that a command must not reach, although its network is on.
 *
 * Every listener here is opened by this program, outside any jail, on a port that the system picks.
 * Which ports those are can matter: in some profiles a Seatbelt rule that denies a port held for a
 * few numbers and not for most (macOS 26.5), so each shape of the list is tried with several. */
#include "jail_runner.h"

#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/un.h>

#define OPEN 8

static uint16_t g_ports[OPEN];

/* A listener that never accepts: the backlog is enough for connect() to succeed. Every address of
 * this machine reaches it, by IPv4 and by IPv6. */
static int open_everywhere(uint16_t *port) {
  struct sockaddr_in6 addr;
  socklen_t len = sizeof addr;
  int off = 0;
  memset(&addr, 0, sizeof addr);
  addr.sin6_family = AF_INET6;
  int fd = socket(AF_INET6, SOCK_STREAM, 0);
  if (fd < 0) return -1;
  if (setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, &off, sizeof off) != 0 ||
      bind(fd, (struct sockaddr *)&addr, sizeof addr) != 0 || listen(fd, 128) != 0 ||
      getsockname(fd, (struct sockaddr *)&addr, &len) != 0) {
    close(fd);
    return -1;
  }
  *port = ntohs(addr.sin6_port);
  return fd;
}

static int is_refused(const uint16_t *refused, uint16_t port) {
  for (; *refused != 0; refused++) {
    if (*refused == port) return 1;
  }
  return 0;
}

/* Run one command that tries every port at `host`, and compare what it met with the list. */
static void check_reach(const char *host, const uint16_t *refused) {
  char list[OPEN * 6 + 1] = "", wanted[OPEN + 2] = "";
  for (size_t i = 0; i < OPEN; i++) {
    size_t at = strlen(list);
    snprintf(list + at, sizeof list - at, "%s%u", i > 0 ? "," : "", (unsigned)g_ports[i]);
    wanted[i] = is_refused(refused, g_ports[i]) ? 'r' : 'w';
  }
  wanted[OPEN] = '\n';
  g_jail.ports = refused;
  CHECK_EQ_INT(in_jail(HELPER("reach", host, list)), WORKED);
  if (strcmp(g_out.text, wanted) != 0) fprintf(stderr, "     at %s, ports %s\n", host, list);
  CHECK_EQ_STR(g_out.text, wanted);
}

/* Lists of one, of several in the order they were opened, and of the same backwards. */
static void check_every_list(const char *host) {
  for (size_t i = 0; i < OPEN; i++) check_reach(host, (const uint16_t[]){g_ports[i], 0});
  check_reach(host, (const uint16_t[]){g_ports[1], g_ports[4], g_ports[6], 0});
  check_reach(host, (const uint16_t[]){g_ports[6], g_ports[4], g_ports[1], 0});
  check_reach(host, (const uint16_t[]){g_ports[0], g_ports[1], g_ports[2], g_ports[3], g_ports[4], 0});
  check_reach(host, (const uint16_t[]){0}); /* an empty list refuses nothing */
}

static void test_refused_ports(void) {
  static const int32_t NETWORKS[] = {RCN_NET_ALLOW, RCN_NET_LOOPBACK};
  for (size_t n = 0; n < sizeof NETWORKS / sizeof NETWORKS[0]; n++) {
    use_jail(RCN_JAIL_WORKSPACE_WRITE, NETWORKS[n], roots_plain(), NULL);
    check_every_list("127.0.0.1");
    check_every_list("::1");
    /* The other names of this machine lead to the same server. */
    const uint16_t some[] = {g_ports[5], g_ports[2], 0};
    check_reach("0.0.0.0", some);
    check_reach("::", some);
    if (NETWORKS[n] == RCN_NET_ALLOW) check_reach("::ffff:127.0.0.1", some);
  }
  /* A loopback booth never reaches an IPv4 address written as an IPv6 one, refused or not. */
  char port[16];
  snprintf(port, sizeof port, "%u", (unsigned)g_ports[2]);
  g_jail.ports = (const uint16_t[]){g_ports[2], 0};
  CHECK_EQ_INT(in_jail(HELPER("reach", "::ffff:127.0.0.1", port)), WORKED);
  CHECK_EQ_STR(g_out.text, "r\n");
  /* Nothing else about a booth changes with the list. */
  CHECK_EQ_INT(in_jail(HELPER("listen")), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("listenany")), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("tcpstart", "192.0.2.1", "9")), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("unixserver", at("tmp"))), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/ports.txt"))), WORKED);
  CHECK(file_is(at("root/ports.txt"), "jailed\n"));
  g_jail.network = RCN_NET_ALLOW;
  CHECK_EQ_INT(in_jail(HELPER("listen")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("tcpstart", "192.0.2.1", "9")), WORKED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("outside/ports.txt"))), REFUSED);
  CHECK(!exists(at("outside/ports.txt")));
  /* With the network off the list adds nothing and takes nothing away. */
  g_jail.network = RCN_NET_DENY;
  CHECK_EQ_INT(in_jail(HELPER("reach", "127.0.0.1", port)), WORKED);
  CHECK_EQ_STR(g_out.text, "r\n");
}

/* Listen on a Unix socket at `path`, outside any jail. */
static int open_unix(const char *path) {
  struct sockaddr_un addr;
  memset(&addr, 0, sizeof addr);
  addr.sun_family = AF_UNIX;
  if (strlen(path) >= sizeof addr.sun_path) return -1;
  memcpy(addr.sun_path, path, strlen(path) + 1);
  int fd = socket(AF_UNIX, SOCK_STREAM, 0);
  if (fd >= 0 && (bind(fd, (struct sockaddr *)&addr, sizeof addr) != 0 || listen(fd, 128) != 0)) {
    close(fd);
    return -1;
  }
  return fd;
}

static void test_refused_sockets(void) {
  /* The scratch tree can be too deep for the name of a socket, so these lie in a short place. */
  char dir[] = "/tmp/rcn-sock-XXXXXX";
  CHECK(mkdtemp(dir) != NULL);
  char shut[64], open[64], by_link[64];
  snprintf(shut, sizeof shut, "%s/shut", dir);
  snprintf(open, sizeof open, "%s/open", dir);
  snprintf(by_link, sizeof by_link, "%s/link", dir);
  int first = open_unix(shut), second = open_unix(open);
  CHECK(first >= 0 && second >= 0);
  CHECK_EQ_INT(symlink(shut, by_link), 0);
  CHECK(available(HELPER("unix", shut)) && available(HELPER("unix", open)));

  const char *const roots[] = {dir, NULL};
  static const int32_t NETWORKS[] = {RCN_NET_ALLOW, RCN_NET_LOOPBACK};
  for (size_t n = 0; n < sizeof NETWORKS / sizeof NETWORKS[0]; n++) {
    use_jail(RCN_JAIL_WORKSPACE_WRITE, NETWORKS[n], roots, NULL);
    CHECK_EQ_INT(in_jail(HELPER("unix", shut)), WORKED); /* without the list it is reached */
    g_jail.sockets = CMD(shut);
    CHECK_EQ_INT(in_jail(HELPER("unix", shut)), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("unix", by_link)), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("unix", open)), WORKED);
    /* The command may write in this folder. It must not get at the socket by another name. */
    char moved[64];
    snprintf(moved, sizeof moved, "%s/moved", dir);
    CHECK_EQ_INT(in_jail(HELPER("rename", shut, moved)), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("link", shut, moved)), REFUSED);
    CHECK(exists(shut) && !exists(moved));
    /* A port and a socket in one list, and a port that is open to it. */
    const uint16_t some[] = {g_ports[3], g_ports[0], 0};
    check_reach("127.0.0.1", some);
    CHECK_EQ_INT(in_jail(HELPER("unix", shut)), REFUSED);
    CHECK_EQ_INT(in_jail(HELPER("unix", open)), WORKED);
  }
  close(first);
  close(second);
  unlink(shut);
  unlink(open);
  unlink(by_link);
  rmdir(dir);
}

static rcn_status wrap_with(const uint16_t *ports, const char *const *sockets) {
  rcn_jail_opts opts = {.struct_size = sizeof opts,
                        .mode = RCN_JAIL_READ_ONLY,
                        .network = RCN_NET_ALLOW,
                        .refused_ports = ports,
                        .refused_sockets = sockets};
  char **argv = NULL;
  rcn_status status = rcn_jail_wrap(g_self, &opts, CMD("/bin/echo"), &argv);
  rcn_argv_free(argv);
  return status;
}

/* The launcher reads the ports back from text that anyone can write, and refuses what is not one. */
static void test_launcher_reads_ports(void) {
  static const char *const BAD[] = {"", "0", "65536", "99999999999999999999", "-1", "+80", " 80", "80 ", "0x50", "80,81"};
  for (size_t i = 0; i < sizeof BAD / sizeof BAD[0]; i++) {
    run(NULL, CMD(g_self, "__jail", "--mode", "ro", "--net", "allow", "--no-port", BAD[i], "--", "/bin/echo", "ran"), &g_out);
    CHECK_EQ_INT(g_out.exit_code, 126);
    CHECK(one_jail_line(&g_out));
  }
}

/* No silent fallback: where a list cannot be kept, a request that has one is refused. */
static void test_a_list_that_cannot_be_kept(void) {
  rcn_status wanted = g_caps.net_refuse ? RCN_OK : RCN_E_UNSUPPORTED;
  CHECK_EQ_INT(wrap_with((const uint16_t[]){80, 0}, NULL), wanted);
  CHECK_EQ_INT(wrap_with(NULL, CMD("/tmp/no-such-socket")), wanted);
  CHECK_EQ_INT(wrap_with((const uint16_t[]){0}, CMD(NULL)), RCN_OK);
  CHECK_EQ_INT(wrap_with(NULL, CMD("")), RCN_E_INVAL);
#ifdef __APPLE__
  CHECK_EQ_INT(g_caps.net_refuse, g_caps.fs_confine);
#else
  CHECK_EQ_INT(g_caps.net_refuse, 0);
#endif
}

int main(int argc, char **argv) {
  int code = start_program(argc, argv);
  if (code >= 0) return code;
  if (!g_caps.fs_confine || tree_is_in_system_temp()) {
    fprintf(stderr, "SKIP the tests that run a jail: %s, in %s\n", g_caps.detail, g_base);
  } else {
    RUN(test_a_list_that_cannot_be_kept);
    RUN(test_launcher_reads_ports);
    int listeners[OPEN];
    int ready = g_caps.net_refuse;
    for (size_t i = 0; i < OPEN; i++) {
      listeners[i] = open_everywhere(&g_ports[i]);
      if (listeners[i] < 0) ready = 0;
    }
    if (ready) {
      RUN(test_refused_ports);
      RUN(test_refused_sockets);
    } else {
      fprintf(stderr, "SKIP the tests that refuse a server: %s\n", g_caps.net_refuse ? strerror(errno) : g_caps.detail);
    }
    for (size_t i = 0; i < OPEN; i++) close(listeners[i]);
  }
  remove_tree();
  return check_done();
}
