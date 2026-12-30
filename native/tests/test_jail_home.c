/*
 * Tests of the booth when the project is a home folder, or holds one.
 *
 * What a person's programs run or read as settings lies in the home folder: files whose names start
 * with a dot, and `Library`. A command may write what else is in the project, and nothing of that.
 * See test_jail.c for how a test program works.
 */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#ifndef _DARWIN_C_SOURCE
#define _DARWIN_C_SOURCE
#endif

#include "jail_runner.h"

#include <stdio.h>

/* Run `cmd` in a jail that may write `roots`, beside the home folder `people/ada`. */
static int beside(const char *const *roots, const char *const *kept, const char *const *cmd) {
  static char home[PATH_MAX];
  use_jail(RCN_JAIL_WORKSPACE_WRITE, g_net, roots, NULL);
  g_jail.home = pin(home, "people/ada");
  g_jail.kept = kept;
  return in_jail(cmd);
}

static void make_home(void) {
  const char *const folders[] = {"people",
                                 "people/ada",
                                 "people/ada/.config",
                                 "people/ada/.config/editor",
                                 "people/ada/.cache",
                                 "people/ada/.cache/tool",
                                 "people/ada/Documents",
                                 "people/ada/code",
                                 "people/ada/code/.app",
                                 "people/ada/Library",
                                 "people/ada/Library/LaunchAgents",
                                 "people/ada/dotfiles",
                                 "people/ada/dotfiles/deep",
                                 "people/ben"};
  for (size_t i = 0; i < sizeof folders / sizeof folders[0]; i++) CHECK_EQ_INT(mkdir(at(folders[i]), 0755), 0);
  const char *const files[] = {"people/ada/.zshrc",          "people/ada/.config/editor/init", "people/ada/notes.txt",
                               "people/ada/Documents/a.txt", "people/ada/dotfiles/profile",    "people/ada/dotfiles/deep/other"};
  for (size_t i = 0; i < sizeof files / sizeof files[0]; i++) put_file(at(files[i]), "mine\n");
  CHECK_EQ_INT(symlink("dotfiles/profile", at("people/ada/.profile")), 0);
}

/* What a command may not do in the home folder, from a project that is it or holds it. */
static void check_what_is_kept(const char *const *roots) {
  char library[PATH_MAX], profile[PATH_MAX], none[PATH_MAX], away[PATH_MAX], made[PATH_MAX];
  const char *const *kept = CMD(pin(library, "people/ada/Library"), pin(profile, "people/ada/dotfiles/profile"),
                                pin(none, "people/ada/Applications"));
  pin(away, "people/ada/Documents/taken");

  const char *const files[] = {"people/ada/.zshrc",
                               "people/ada/.profile", /* a link: what it leads to */
                               "people/ada/dotfiles/profile",
                               "people/ada/.config/editor/init",
                               "people/ada/.config/editor/new",
                               "people/ada/.zshenv", /* not there yet */
                               "people/ada/Library/LaunchAgents/me.plist",
                               "people/ada/Applications"};
  for (size_t i = 0; i < sizeof files / sizeof files[0]; i++) {
    int code = beside(roots, kept, HELPER("write", at(files[i])));
    if (code != REFUSED) fprintf(stderr, "     written: %s\n", files[i]);
    CHECK_EQ_INT(code, REFUSED);
  }
  CHECK(file_is(at("people/ada/.zshrc"), "mine\n") && file_is(at("people/ada/dotfiles/profile"), "mine\n"));

  const char *const places[] = {"people/ada/.zshrc", "people/ada/.config", "people/ada/.config/editor", "people/ada/Library",
                                "people/ada/.profile", "people/ada/dotfiles/profile"};
  for (size_t i = 0; i < sizeof places / sizeof places[0]; i++) {
    CHECK_EQ_INT(beside(roots, kept, HELPER("rename", at(places[i]), away)), REFUSED);
    CHECK(exists(at(places[i])));
  }
  CHECK_EQ_INT(beside(roots, kept, HELPER("unlink", at("people/ada/.profile"))), REFUSED);
  CHECK_EQ_INT(beside(roots, kept, HELPER("mkdir", at("people/ada/.new"))), REFUSED);
  /* Something prepared elsewhere is not put there either. */
  CHECK_EQ_INT(beside(roots, kept, HELPER("mkdir", pin(made, "people/ada/Documents/made"))), WORKED);
  CHECK_EQ_INT(beside(roots, kept, HELPER("rename", made, at("people/ada/.ssh"))), REFUSED);
  CHECK_EQ_INT(beside(roots, kept, HELPER("rename", made, at("people/ada/Applications"))), REFUSED);
  CHECK_EQ_INT(rmdir(made), 0);
  /* A name with a dot is kept in the home folder alone. */
  CHECK_EQ_INT(beside(roots, kept, HELPER("write", at("people/ada/code/.app/new"))), WORKED);
  CHECK_EQ_INT(beside(roots, kept, HELPER("write", at("people/ada/code/.env"))), WORKED);

  /* The rest is the project. */
  const char *const free_files[] = {"people/ada/notes.txt", "people/ada/Documents/a.txt", "people/ada/Documents/new.txt",
                                    "people/ada/dotfiles/deep/other"};
  for (size_t i = 0; i < sizeof free_files / sizeof free_files[0]; i++) {
    CHECK_EQ_INT(beside(roots, kept, HELPER("write", at(free_files[i]))), WORKED);
    CHECK(file_is(at(free_files[i]), "jailed\n"));
    put_file(at(free_files[i]), "mine\n");
  }
  CHECK_EQ_INT(beside(roots, kept, HELPER("rename", at("people/ada/Documents/new.txt"), at("people/ada/code/new.txt"))), WORKED);
#ifdef __APPLE__
  CHECK_EQ_INT(beside(roots, kept, HELPER("write", at("people/ada/new.txt"))), WORKED);
#else
  /* Landlock grants a directory with all that is in it. So each entry is granted by itself, and none can be added
   * beside them. */
  CHECK_EQ_INT(beside(roots, kept, HELPER("write", at("people/ada/new.txt"))), REFUSED);
#endif
  unlink(at("people/ada/new.txt"));
  unlink(at("people/ada/code/new.txt"));
}

static void test_a_project_that_is_the_home_folder(void) {
  char home[PATH_MAX];
  check_what_is_kept(CMD(pin(home, "people/ada")));
}

static void test_a_project_that_holds_the_home_folder(void) {
  char people[PATH_MAX], beside_it[PATH_MAX];
  const char *const *roots = CMD(pin(people, "people"));
  check_what_is_kept(roots);
  CHECK_EQ_INT(beside(roots, NULL, HELPER("write", pin(beside_it, "people/ben/.any"))), WORKED);
  /* By another name it would be a folder like any other. */
  CHECK_EQ_INT(beside(roots, NULL, HELPER("rename", at("people/ada"), at("people/ben/ada"))), REFUSED);
  CHECK(exists(at("people/ada/.zshrc")));
}

/* A project in the home folder is a project like any other, also where the home folder keeps something. */
static void test_a_project_in_the_home_folder(void) {
  char project[PATH_MAX], home[PATH_MAX], cache[PATH_MAX], library[PATH_MAX];
  const char *const *kept = CMD(pin(library, "people/ada/Library"));
  const char *const *editor = CMD(pin(project, "people/ada/.config/editor"));
  CHECK_EQ_INT(beside(editor, kept, HELPER("write", at("people/ada/.config/editor/init"))), WORKED);
  CHECK_EQ_INT(beside(editor, kept, HELPER("write", at("people/ada/.config/editor/.new"))), WORKED);
  CHECK_EQ_INT(beside(editor, kept, HELPER("write", at("people/ada/.zshrc"))), REFUSED);
  CHECK_EQ_INT(beside(editor, kept, HELPER("write", at("people/ada/notes.txt"))), REFUSED);
  /* A folder that the person named besides the home folder. */
  const char *const *both = CMD(pin(home, "people/ada"), pin(cache, "people/ada/.cache/tool"));
  CHECK_EQ_INT(beside(both, kept, HELPER("write", at("people/ada/.cache/tool/new"))), WORKED);
  CHECK_EQ_INT(beside(both, kept, HELPER("unlink", at("people/ada/.cache/tool/new"))), WORKED);
  CHECK_EQ_INT(beside(both, kept, HELPER("write", at("people/ada/.cache/other"))), REFUSED);
  CHECK_EQ_INT(beside(both, kept, HELPER("rename", cache, at("people/ada/Documents/taken"))), REFUSED);
}

/* A home folder that is not there protects nothing, so a jail that is told of one does not start. */
static void test_a_home_folder_that_is_missing(void) {
  char home[PATH_MAX], target[PATH_MAX];
  char **argv = NULL;
  rcn_jail_opts opts = {.struct_size = sizeof opts,
                        .mode = RCN_JAIL_WORKSPACE_WRITE,
                        .network = g_net,
                        .writable_roots = roots_plain(),
                        .home_root = pin(home, "people/nobody")};
  const char *const *cmd = HELPER("write", pin(target, "root/by-nobody.txt"));
  CHECK(available(cmd));
  CHECK_EQ_INT(unlink(target), 0);
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, cmd, &argv), RCN_E_INVAL);
  CHECK(argv == NULL);
  /* Nor one that went away before the launcher looked. */
  CHECK_EQ_INT(mkdir(home, 0755), 0);
  CHECK_EQ_INT(rcn_jail_wrap(g_self, &opts, cmd, &argv), RCN_OK);
  CHECK_EQ_INT(rmdir(home), 0);
  if (argv != NULL) run(NULL, (const char *const *)argv, &g_out);
  CHECK_EQ_INT(g_out.exit_code, 126);
  CHECK(one_jail_line(&g_out) && !exists(target));
  rcn_argv_free(argv);
}

int main(int argc, char **argv) {
  int code = start_program(argc, argv);
  if (code >= 0) return code;
  if (!g_caps.fs_confine || tree_is_in_system_temp()) {
    fprintf(stderr, "SKIP the tests that run a jail: %s, in %s\n", g_caps.detail, g_base);
  } else {
    make_home();
    RUN(test_a_project_that_is_the_home_folder);
    RUN(test_a_project_that_holds_the_home_folder);
    RUN(test_a_project_in_the_home_folder);
    RUN(test_a_home_folder_that_is_missing);
  }
  remove_tree();
  return check_done();
}
