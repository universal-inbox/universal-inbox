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
      And my contexts are, each with an empty note, without a parent and active:
        | name     | project | mirrored |
        | Inbox    | 1111    | yes      |
        | Project2 | 2222    | yes      |
      And the context "Inbox" was created once, by the Todoist task sync, and not changed since
      And the context "Project2" was created once, by the Todoist task sync, and not changed since

    Scenario: A deleted project gets no context, and an archived one gets an active context
      Given Todoist lists these projects:
        | id   | name             | state    |
        | 1111 | Inbox            | active   |
        | 3333 | Deleted project  | deleted  |
        | 4444 | Archived project | archived |
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note, without a parent and active:
        | name             | project | mirrored |
        | Archived project | 4444    | yes      |
        | Inbox            | 1111    | yes      |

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
      Then my contexts are, each with an empty note, without a parent and active:
        | name           | project | mirrored |
        | My name for it | 2222    | no       |
        | Project2       |         | no       |
        | Project2       | 3333    | yes      |

    Scenario: The contexts of another user are left alone, and the same project is mirrored for each
      Given another user is signed in
      And that other user mirrors the Todoist project "2222" as "Their name"
      And Todoist lists these projects:
        | id   | name     | state  |
        | 2222 | Project2 | active |
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note, without a parent and active:
        | name     | project | mirrored |
        | Project2 | 2222    | yes      |
      And the contexts of that other user are still:
        | name       | project | mirrored |
        | Their name | 2222    | yes      |

  Rule: A failing context step does not change the task sync

    Scenario: Todoist fails to list the projects after the items were synced
      When I sync the tasks of my Todoist connection, which reports no item and cannot list the projects
      Then the sync created no task
      And I have no context
      And my Todoist connection recorded a completed tasks sync, without failure
