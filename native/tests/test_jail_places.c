/*
 * Tests of where the booth lets a command write when an earlier command tried to change that.
 *
 * Every command is a jail of its own, and where it may write follows from names: the project, the
 * person's other folders, TMPDIR. A jailed command must not be able to give one of these names
 * another meaning for the next one. See test_jail.c for how a test program works.
 */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#ifndef _DARWIN_C_SOURCE
#define _DARWIN_C_SOURCE
#endif

#include "jail_runner.h"

#include <signal.h>
#include <stdio.h>

/* 1 when a jailed command cannot move `place` to `away`. What it could move is put back. */
static int stays(const char *place, const char *away) {
  int code = in_jail(HELPER("rename", place, away));
  if (code == WORKED) CHECK_EQ_INT(rename(away, place), 0);
  return code == REFUSED;
}

/* Where a command may write is worked out again for the next one. So a command must not move such a place away, or a
 * directory above it: a link in its stead would have the next one write wherever it leads. */
static void test_writable_places_stay(void) {
  char temp[PATH_MAX], gone[PATH_MAX], decoy[PATH_MAX], away[PATH_MAX], above[PATH_MAX], deep[PATH_MAX];
  pin(temp, "tmp");
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);
  CHECK(stays(g_root, pin(away, "tmp/moved")));
  CHECK(stays(temp, pin(away, "root/moved")));
  CHECK_EQ_INT(mkdir(pin(decoy, "root/decoy-place"), 0755), 0);
  CHECK(!stays(decoy, away)); /* what is in them can be moved as before */
#ifdef __APPLE__
  CHECK_EQ_INT(in_jail(HELPER("swap", decoy, temp)), REFUSED);
#endif
  /* Nor may it be the one to make such a place, when that is gone. */
  CHECK_EQ_INT(rename(temp, pin(gone, "tmp-gone")), 0);
  CHECK_EQ_INT(in_jail(HELPER("symlink", at("outside"), temp)), REFUSED);
  unlink(temp);
  CHECK_EQ_INT(rename(gone, temp), 0);
  use_jail(RCN_JAIL_READ_ONLY, g_net, NULL, NULL);
  CHECK(stays(temp, pin(away, "tmp-moved")));

  /* A project in the temp folder: there the directories above it are writable too. */
  CHECK_EQ_INT(mkdir(pin(above, "tmp/above"), 0755), 0);
  CHECK_EQ_INT(mkdir(pin(deep, "tmp/above/project"), 0755), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(deep), NULL);
  CHECK_EQ_INT(in_jail(HELPER("write", at("tmp/above/project/in.txt"))), WORKED);
  pin(away, "tmp/moved");
#ifdef __APPLE__
  CHECK(stays(deep, away) && stays(above, away));
#else
  /* Landlock grants a directory with all that is in it, and cannot take a part back. */
  CHECK(!stays(above, away));
#endif
}

/* A jail that does not start, because `place` is a link that a command could have made. */
static int refused_for_a_link(const char *const *cmd, const char *place) {
  return in_jail_silently(NULL, cmd) == 126 && one_jail_line(&g_out) && strstr(g_out.text, place) != NULL;
}

/* So a link says where a command may write only when no command can have put it there. */
static void test_links_in_writable_places(void) {
  char outside[PATH_MAX], project[PATH_MAX], near[PATH_MAX], far[PATH_MAX], temp[PATH_MAX];
  char target[PATH_MAX];
  pin(target, "outside/by-a-link.txt");
  const char *const *cmd = HELPER("write", target);
  /* Without a jail it can write there, so a refusal below is the jail's doing. */
  CHECK(available(cmd));
  CHECK_EQ_INT(unlink(target), 0);
  pin(outside, "outside");
  pin(temp, "tmp");

  /* The project itself, in the temp folder of the command. */
  CHECK_EQ_INT(symlink(outside, pin(project, "tmp/project")), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(project), NULL);
  CHECK(refused_for_a_link(cmd, temp));
  /* The directory above it. */
  CHECK_EQ_INT(mkdir(at("outside/project"), 0755), 0);
  CHECK_EQ_INT(symlink(outside, at("tmp/up")), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(pin(near, "tmp/up/project")), NULL);
  CHECK(refused_for_a_link(cmd, temp));
  /* Another folder of the person, in the project. */
  CHECK_EQ_INT(symlink(outside, pin(near, "root/shared")), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(g_root, near), NULL);
  CHECK(refused_for_a_link(cmd, g_root));
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(near, g_root), NULL);
  CHECK(refused_for_a_link(cmd, g_root));
  /* A link that no command can change, which leads to one. */
  CHECK_EQ_INT(symlink(near, pin(far, "far")), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(g_root, far), NULL);
  CHECK(refused_for_a_link(cmd, g_root));
  CHECK(!exists(target));

  /* The temp folder of the command. It is left out then, and the command runs. */
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);
  CHECK_EQ_INT(setenv("TMPDIR", near, 1), 0);
  CHECK_EQ_INT(in_jail(cmd), REFUSED);
  CHECK_EQ_INT(setenv("TMPDIR", far, 1), 0);
  CHECK_EQ_INT(in_jail(cmd), REFUSED);
  CHECK_EQ_INT(in_jail(HELPER("write", at("root/still-runs.txt"))), WORKED);
  CHECK(file_is(at("root/still-runs.txt"), "jailed\n"));
  if (exists(at("ROOT/file.txt"))) { /* the same link, on a volume that takes a name in any case */
    CHECK_EQ_INT(setenv("TMPDIR", at("ROOT/shared"), 1), 0);
    CHECK_EQ_INT(in_jail(cmd), REFUSED);
  }

  /* Links of the person, where no command can write, lead where they always did. */
  CHECK_EQ_INT(mkdir(at("other"), 0755), 0);
  CHECK_EQ_INT(symlink("other", pin(far, "to-other")), 0);
  CHECK_EQ_INT(setenv("TMPDIR", far, 1), 0);
  CHECK_EQ_INT(in_jail(HELPER("write", at("other/temp.txt"))), WORKED);
  CHECK_EQ_INT(setenv("TMPDIR", temp, 1), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(g_root, far), NULL);
  CHECK_EQ_INT(in_jail(HELPER("write", at("other/shared.txt"))), WORKED);
  /* Except when the folder that it leads to would open the link itself to commands. */
  CHECK_EQ_INT(symlink(at("other"), pin(near, "other/self")), 0);
  CHECK_EQ_INT(setenv("TMPDIR", near, 1), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots_plain(), NULL);
  CHECK_EQ_INT(in_jail(HELPER("write", at("other/self.txt"))), REFUSED);
  CHECK_EQ_INT(setenv("TMPDIR", temp, 1), 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(near), NULL);
  CHECK(refused_for_a_link(HELPER("write", at("other/self.txt")), at("other")));
}

/* The places are looked up twice: for the launcher's arguments, and by the launcher. A link that is there only the second
 * time was made by a command that still runs, also where this one may not write: a project can be a worktree in another
 * one, whose commands may write all of the way to it. */
static void test_a_link_that_comes_before_the_launcher(void) {
  char place[PATH_MAX], target[PATH_MAX];
  pin(target, "outside/nested/late.txt");
  CHECK_EQ_INT(mkdir(at("outside/nested"), 0755), 0);
  CHECK_EQ_INT(mkdir(at("around"), 0755), 0);
  CHECK_EQ_INT(mkdir(pin(place, "around/nested"), 0755), 0);
  rcn_jail_opts opts = {
      .struct_size = sizeof opts, .mode = RCN_JAIL_WORKSPACE_WRITE, .network = g_net, .writable_roots = CMD(place)};
  char **argv = NULL;
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, HELPER("write", target), &argv), RCN_OK);
  if (argv == NULL) return;

  CHECK_EQ_INT(rename(at("around"), at("around-gone")), 0);
  CHECK_EQ_INT(symlink(at("outside"), at("around")), 0);
  run(NULL, (const char *const *)argv, &g_out);
  CHECK_EQ_INT(g_out.exit_code, 126);
  CHECK(one_jail_line(&g_out) && strstr(g_out.text, place) != NULL);
  CHECK(!exists(target));

  CHECK_EQ_INT(unlink(at("around")), 0);
  CHECK_EQ_INT(rename(at("around-gone"), at("around")), 0);
  run(NULL, (const char *const *)argv, &g_out);
  CHECK_EQ_INT(g_out.exit_code, REFUSED); /* it starts, and may not write there */
  rcn_argv_free(argv);
}

/* The project was resolved when the run began, so a link on the way to it was put there since. */
static void test_a_link_on_the_way_to_the_project(void) {
  char project[PATH_MAX], shared[PATH_MAX], target[PATH_MAX];
  pin(target, "outside/nested/by-the-project.txt");
  const char *const *cmd = HELPER("write", target);
  rcn_jail_opts opts = {.struct_size = sizeof opts,
                        .mode = RCN_JAIL_WORKSPACE_WRITE,
                        .network = g_net,
                        .writable_roots = CMD(pin(shared, "other")),
                        .project_root = pin(project, "way/nested")};
  char **argv = NULL;
  CHECK_EQ_INT(symlink(at("outside"), at("way")), 0);
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, cmd, &argv), RCN_E_INVAL);
  CHECK_EQ_INT(rcn_last_errno(), ELOOP);
  CHECK(argv == NULL);
  /* One in its own place. */
  opts.project_root = at("way");
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, cmd, &argv), RCN_E_INVAL);

  /* Without one it is written like the other places, and nothing else is. */
  CHECK_EQ_INT(unlink(at("way")), 0);
  CHECK_EQ_INT(mkdir(at("way"), 0755), 0);
  CHECK_EQ_INT(mkdir(project, 0755), 0);
  opts.project_root = project;
  const char *const places[] = {at("way/nested/in.txt"), at("other/in.txt"), target, at("way/beside.txt")};
  for (size_t i = 0; i < sizeof places / sizeof places[0]; i++) {
    CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, HELPER("write", places[i]), &argv), RCN_OK);
    if (argv == NULL) continue;
    run(NULL, (const char *const *)argv, &g_out);
    CHECK_EQ_INT(g_out.exit_code, i < 2 ? WORKED : REFUSED);
    rcn_argv_free(argv);
  }
#ifdef __APPLE__
  /* Only the system makes links in "/". */
  if (strncmp(project, "/private/", 9) == 0) {
    opts.project_root = project + 8;
    CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, cmd, &argv), RCN_OK);
    rcn_argv_free(argv);
  }
#endif
}

#ifdef __linux__
/* Landlock cannot keep a directory where it is. So a command that still runs can change what the
 * name of a place means while the next one starts, which is refused then or gets the real place. */
static void test_a_place_that_changes_while_commands_start(void) {
  char place[PATH_MAX], decoy[PATH_MAX], target[PATH_MAX];
  CHECK_EQ_INT(mkdir(pin(place, "tmp/changes"), 0755), 0);
  CHECK_EQ_INT(symlink(at("outside"), pin(decoy, "tmp/changes-to")), 0);
  pid_t other = fork();
  if (other == 0) {
    alarm(100);
    for (;;) (void)renameat2(AT_FDCWD, place, AT_FDCWD, decoy, RENAME_EXCHANGE);
  }
  CHECK(other > 0);
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, CMD(place), NULL);
  pin(target, "outside/while-it-changed.txt");
  int started = 0, refused = 0;
  for (int i = 0; other > 0 && i < 600; i++) {
    int code = in_jail_silently(NULL, HELPER("write", target));
    started += code == REFUSED;
    refused += code == 126 && one_jail_line(&g_out);
  }
  if (other > 0) {
    kill(other, SIGKILL);
    waitpid(other, NULL, 0);
    CHECK_EQ_INT(started + refused, 600);
  }
  CHECK(started > 0 && refused > 0); /* it was a folder at times and a link at others */
  CHECK(!exists(target));
}
#endif

int main(int argc, char **argv) {
  int code = start_program(argc, argv);
  if (code >= 0) return code;
  if (!g_caps.fs_confine || tree_is_in_system_temp()) {
    fprintf(stderr, "SKIP the tests that run a jail: %s, in %s\n", g_caps.detail, g_base);
  } else {
    RUN(test_writable_places_stay);
    RUN(test_links_in_writable_places);
    RUN(test_a_link_that_comes_before_the_launcher);
    RUN(test_a_link_on_the_way_to_the_project);
#ifdef __linux__
    RUN(test_a_place_that_changes_while_commands_start);
#endif
  }
  remove_tree();
  return check_done();
}
