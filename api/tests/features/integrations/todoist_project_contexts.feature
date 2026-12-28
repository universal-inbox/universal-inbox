Feature: Mirroring Todoist projects as contexts
  Each Todoist task sync mirrors every project of Todoist as one context of the user. A mirrored
  context is bound to the id of its project, never to its name, and Todoist owns its name. A
  context the user owns is never touched, and neither is the context of another user.

  Background:
    Given I am signed in
    And I am connected to Todoist

  Rule: Every Todoist project is mirrored as one context

    Scenario: A sync creates one context per project, and the tasks still name their project
      Given Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      Then every task names its Todoist project, "Inbox" or "Project2"
      And my contexts are, each with an empty note:
        | name     | project | mirrored | parent | status |
        | Inbox    | 1111    | yes      |        | Active |
        | Project2 | 2222    | yes      |        | Active |
      And the context "Inbox" was created once, by the Todoist task sync, and not changed since
      And the context "Project2" was created once, by the Todoist task sync, and not changed since

    Scenario: A deleted project gets no context, and an archived one gets an archived context
      Given Todoist lists these projects:
        | id   | name             | state    |
        | 1111 | Inbox            | active   |
        | 3333 | Deleted project  | deleted  |
        | 4444 | Archived project | archived |
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note:
        | name             | project | mirrored | parent | status |
        | Archived project | 4444    | yes      |        | Archived |
        | Inbox            | 1111    | yes      |        | Active |

  Rule: Todoist owns the name of a mirrored context

    Scenario: An unchanged project writes nothing, and a renamed one is renamed in place
      Given Todoist lists these projects:
        | id   | name     | state  |
        | 2222 | Project2 | active |
      When I sync the tasks of my Todoist connection, which reports no item
      And I remember my contexts
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are exactly as I remembered them
      And the context "Project2" was created once, by the Todoist task sync, and not changed since
      When Todoist now lists these projects:
        | id   | name            | state  |
        | 2222 | Renamed project | active |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my only context is the one I remembered, renamed to "Renamed project", with its note and binding kept
      And the context "Renamed project" was created, then updated, both by the Todoist task sync

  Rule: A context that is not a mirror of a project is left alone

    Scenario: A context I own is neither renamed nor taken for the context of a project
      Given I own the context "My name for it", bound to the Todoist project "2222" but not mirrored
      And I own the context "Project2", bound to no project
      And Todoist lists these projects:
        | id   | name     | state  |
        | 2222 | Project2 | active |
        | 3333 | Project2 | active |
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note:
        | name           | project | mirrored | parent | status |
        | My name for it | 2222    | no       |        | Active |
        | Project2       |         | no       |        | Active |
        | Project2       | 3333    | yes      |        | Active |

    Scenario: The contexts of another user are left alone, and the same project is mirrored for each
      Given another user is signed in
      And that other user mirrors the Todoist project "2222" as "Their name"
      And Todoist lists these projects:
        | id   | name     | state  |
        | 2222 | Project2 | active |
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note:
        | name     | project | mirrored | parent | status |
        | Project2 | 2222    | yes      |        | Active |
      And the contexts of that other user are still:
        | name       | project | mirrored | parent | status |
        | Their name | 2222    | yes      |        | Active |

  Rule: A failing context step does not change the task sync

    Scenario: Todoist fails to list the projects after the items were synced, with the inbox mirrored
      Given Todoist lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
      When I sync the tasks of my Todoist connection, which reports no item
      And I sync the tasks of my Todoist connection again, which reports no item and cannot list the projects
      Then the sync created no task
      And my Todoist connection recorded a completed tasks sync, without failure

  Rule: A sync that cannot mirror the projects, with no inbox yet, is retried whole

    Scenario: The first sync fails before fetching the items, and the next one brings every task
      When I try to sync the tasks of my Todoist connection, which cannot list the projects and is never asked for its items
      Then the sync failed with "Recoverable error: Failed to sync Todoist resources"
      And my Todoist connection recorded the failure "Failed to synchronize the Todoist projects"
      And I have no context
      Given Todoist lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
      When the backoff of my Todoist tasks sync has elapsed
      And I sync the tasks of my Todoist connection again, which reports its items
      Then every task of mine is bound to the context "Inbox"

  Rule: A task is bound to the context of its Todoist project, by project id

    Scenario: A sync binds every task to the context of its project
      Given Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      Then every task of mine is bound to the context of its Todoist project, by project id

    Scenario: A task whose project is not mirrored yet is bound to the inbox
      Given Todoist can list these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      Then every task of mine is bound to the context "Inbox"

    Scenario: A project rename keeps the bound tasks, and a rerun of the backfill changes nothing
      Given Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      And I remember my tasks, with their contexts
      And Todoist now lists these projects:
        | id   | name            | state  |
        | 1111 | Inbox           | active |
        | 2222 | Renamed project | active |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      And the contexts of my Todoist tasks are backfilled
      Then my tasks are bound to the same contexts as I remembered, and no task event was recorded
      And the backfill bound no task, and left none unmatched or unreadable

    Scenario: The backfill binds by project id, never by name
      Given Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      And I remember my tasks, with their contexts
      And my tasks are all bound to the context "Project2"
      And the context "Project2" is bound to the Todoist project "5555" instead
      And the contexts of my Todoist tasks are backfilled
      Then the backfill bound the tasks of "Inbox", left the tasks of "Project2" unmatched, and found none unreadable
      And my tasks of "Inbox" are bound to the context "Inbox", and my tasks of "Project2" to the context "Project2"
      When the contexts of my Todoist tasks are backfilled again
      Then the backfill bound no task, and still left the tasks of "Project2" unmatched
      And my tasks of "Inbox" are bound to the context "Inbox", and my tasks of "Project2" to the context "Project2"

    Scenario: The backfill corrects a stale binding, and a rerun changes nothing
      Given Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      And I remember my tasks, with their contexts
      And my tasks of the project "Project2" are bound to the context "Inbox"
      And the contexts of my Todoist tasks are backfilled
      Then the backfill bound the tasks of "Project2" again
      And my tasks are bound to the same contexts as I remembered, and no task event was recorded
      When the contexts of my Todoist tasks are backfilled again
      Then the backfill bound no task, and left none unmatched or unreadable
      And my tasks are bound to the same contexts as I remembered, and no task event was recorded

    Scenario: A task update that carries no context never clears the binding
      Given Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      And I remember my tasks, with their contexts
      And a task of mine is updated by a sync that gives it no context
      Then the update was stored, and my tasks are still bound as I remembered

  Rule: A project tree is mirrored as a tree of contexts, resolved on project ids

    Scenario: A tree is mirrored when the parents come before their children
      Given Todoist lists these projects:
        | id | name | state  | parent |
        | A  | A    | active |        |
        | B  | B    | active | A      |
        | C  | C    | active | B      |
        | D  | D    | active | C      |
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note:
        | name | project | mirrored | parent | status |
        | A    | A       | yes      |        | Active |
        | B    | B       | yes      | A      | Active |
        | C    | C       | yes      | B      | Active |
        | D    | D       | yes      | C      | Active |

    Scenario: A tree is mirrored when the children come before their parents
      Given Todoist lists these projects:
        | id | name | state  | parent |
        | D  | D    | active | C      |
        | C  | C    | active | B      |
        | B  | B    | active | A      |
        | A  | A    | active |        |
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note:
        | name | project | mirrored | parent | status |
        | A    | A       | yes      |        | Active |
        | B    | B       | yes      | A      | Active |
        | C    | C       | yes      | B      | Active |
        | D    | D       | yes      | C      | Active |

    Scenario: A project moved upstream moves its context, and a rerun writes nothing
      Given Todoist lists these projects:
        | id | name | state  | parent |
        | A  | A    | active |        |
        | B  | B    | active | A      |
        | C  | C    | active | B      |
        | D  | D    | active | C      |
      When I sync the tasks of my Todoist connection, which reports no item
      And Todoist now lists these projects:
        | id | name | state  | parent |
        | A  | A    | active |        |
        | B  | B    | active | A      |
        | C  | C    | active | A      |
        | D  | D    | active | C      |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name | project | mirrored | parent | status |
        | A    | A       | yes      |        | Active |
        | B    | B       | yes      | A      | Active |
        | C    | C       | yes      | A      | Active |
        | D    | D       | yes      | C      | Active |
      And the context "C" has the audit events "Created, Updated, Updated", all made by the Todoist task sync
      When I remember my contexts
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are exactly as I remembered them
      And the context "C" has the audit events "Created, Updated, Updated", all made by the Todoist task sync

    Scenario: A project that is archived upstream is archived, and unarchived again
      Given Todoist lists these projects:
        | id   | name     | state  |
        | 2222 | Project2 | active |
      When I sync the tasks of my Todoist connection, which reports no item
      And Todoist now lists these projects:
        | id   | name     | state    |
        | 2222 | Project2 | archived |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name     | project | mirrored | parent | status   |
        | Project2 | 2222    | yes      |        | Archived |
      When the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      And Todoist now lists these projects:
        | id   | name     | state  |
        | 2222 | Project2 | active |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name     | project | mirrored | parent | status |
        | Project2 | 2222    | yes      |        | Active |
      And the context "Project2" has the audit events "Created, Updated, Updated", all made by the Todoist task sync

    Scenario: A cycle and a parent that is not listed put their projects at the root
      Given Todoist lists these projects:
        | id | name   | state  | parent |
        | X  | X      | active | Y      |
        | Y  | Y      | active | X      |
        | O  | Orphan | active | gone   |
        | Z  | Z      | active | X      |
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note:
        | name   | project | mirrored | parent | status |
        | X      | X       | yes      |        | Active |
        | Y      | Y       | yes      |        | Active |
        | Orphan | O       | yes      |        | Active |
        | Z      | Z       | yes      | X      | Active |

  Rule: Only a context that Todoist owns is written or taken as a parent

    Scenario: A context I own under a mirrored one, and a tombstoned context, are left alone
      Given Todoist lists these projects:
        | id | name | state  | parent |
        | A  | A    | active |        |
        | T  | T    | active |        |
      When I sync the tasks of my Todoist connection, which reports no item
      And I own the context "Mine", under the context "A"
      And the context "T" is tombstoned
      And I remember my contexts
      And Todoist now lists these projects:
        | id | name    | state    | parent |
        | A  | A       | active   |        |
        | T  | Renamed | archived | A      |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are exactly as I remembered them

    Scenario: A project under a tombstoned context, or under one I own, is mirrored at the root
      Given Todoist lists these projects:
        | id | name | state  |
        | T  | T    | active |
      When I sync the tasks of my Todoist connection, which reports no item
      And the context "T" is tombstoned
      And I own the context "Mine", bound to the Todoist project "U" but not mirrored
      And I remember my contexts
      And Todoist now lists these projects:
        | id | name | state  | parent |
        | U  | U    | active |        |
        | T  | T    | active |        |
        | M  | M    | active | U      |
        | N  | N    | active | T      |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then the context "M" has no parent
      And the context "N" has no parent
      And the context "Mine" is exactly as I remembered it
