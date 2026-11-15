Feature: Tasks are bound to contexts by id
  A task lives in a context, never in a project name: the inbox is told by the flag of Todoist,
  a rename keeps every binding, contexts are searched anywhere in their tree, and a task is
  created or moved by the id of its destination. The default projects stored in the settings
  move to contexts after a Todoist sync.

  Background:
    Given I am signed in

  Rule: The inbox is told by its flag, not by its name

    Background:
      Given I am connected to Todoist

    Scenario: The first sync binds the tasks, and tells the inbox by its flag
      Given Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      Then the task of the Todoist item "1123" is in the context "Inbox", which is my inbox, and the sync gave it one notification
      And the task of the Todoist item "1456" is in the context "Project2", whose path is "Project2", which is not my inbox

    Scenario: A project named Inbox is not the inbox
      Given Todoist can list these projects:
        | id   | name               | state  | parent | inbox |
        | 1111 | Inbox              | active |        |       |
        | 2222 | Project2           | active |        |       |
        | 9999 | Boîte de réception | active |        | yes   |
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      Then the task of the Todoist item "1123" is in the context "Inbox", which is not my inbox, and the sync gave it no notification

  Rule: A rename keeps every binding

    Background:
      Given I am connected to Todoist

    Scenario: Renaming a project in Todoist renames its context, and every task stays bound
      Given Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      And I remember my tasks, with their contexts
      And Todoist now lists these projects:
        | id   | name   | state  |
        | 1111 | Inbox  | active |
        | 2222 | Launch | active |
      And I sync the tasks of my Todoist connection again, which reports no item
      Then every task of mine is still bound to the context it was bound to
      And my tasks of "Project2" are in the context "Launch"

  Rule: Contexts are searched anywhere in their tree

    Background:
      Given I am connected to Todoist

    Scenario: A context is found by any segment of its path, and shown with its whole path
      Given Todoist lists these projects:
        | id   | name         | state    | parent | inbox |
        | 1111 | Inbox        | active   |        | yes   |
        | 2222 | Project2     | active   |        |       |
        | 10   | Work         | active   |        |       |
        | 11   | Clients      | active   | 10     |       |
        | 12   | Acme         | active   | 11     |       |
        | 13   | Old clients  | archived |        |       |
        | 14   | Gone clients | active   |        |       |
      When I sync the tasks of my Todoist connection, which reports no item
      And the context "Gone clients" is tombstoned
      And I search my contexts for "CLIENTS"
      Then I find these contexts, in that order:
        | path                  |
        | Work / Clients        |
        | Work / Clients / Acme |
      When I search my contexts for ""
      Then I find 5 contexts, my inbox "Inbox" first, and none of them archived or tombstoned
      When I search my contexts for ".*"
      Then I find no context

  Rule: A task is created in a destination that is told by its id

    Background:
      Given I am connected to GitHub
      And I have a GitHub notification
      And GitHub accepts to mark that notification as done
      And I am connected to Todoist
      And Todoist is never asked to create a project or an item

    Scenario Outline: A destination that does not resolve is refused, and nothing is created in Todoist
      When I create a task from that notification, in <destination>
      Then the app answers 400

      Examples:
        | destination                      |
        | a context that does not exist    |
        | an archived context of mine      |
        | a context of another user        |
        | the TickTick project tt_proj_2222 |

  Rule: A default project is a context of the user

    Background:
      Given I am connected to Todoist

    Scenario Outline: Saving a default project that is not an active context of mine is refused
      When I save <context> as the default project of my Todoist connection
      Then the app answers 400
      And my Todoist connection has no default project

      Examples:
        | context                       |
        | a context that does not exist |
        | an archived context of mine   |
        | a context of another user     |

  Rule: The stored default projects move to contexts after a Todoist sync

    Scenario: A default is resolved by its project id first, then by a unique name, and a rerun changes nothing
      Given I am connected to Todoist, with the stored default project "Former name of Project2" of the Todoist project "2222"
      And I am connected to Linear, with the stored default project "Project2" of the unknown Todoist project "unknown-id"
      And Todoist lists these projects:
        | id   | name     | state  | parent | inbox |
        | 1111 | Inbox    | active |        | yes   |
        | 2222 | Project2 | active |        |       |
      And Todoist is never asked to create a project or an item
      When I sync the tasks of my Todoist connection, which reports no item
      Then the default project of my Todoist connection and of my Linear connection is the context of the Todoist project "2222", without any issue
      When I remember the configuration of my integrations
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my integrations are configured exactly as I remembered

    Scenario: A stored default that resolves to no project is a settings error, and a task created with it fails
      Given I am connected to GitHub
      And I have a GitHub notification
      And GitHub accepts to mark that notification as done
      And I am connected to Todoist, with the stored default project "Gone project" of the Todoist project "gone-id"
      And Todoist lists these projects:
        | id   | name     | state  | parent | inbox |
        | 1111 | Inbox    | active |        | yes   |
        | 2222 | Project2 | active |        |       |
      And Todoist is never asked to create a project or an item
      When I sync the tasks of my Todoist connection, which reports no item
      Then the default project of my Todoist connection is unresolved, "Gone project" of the Todoist project "gone-id", and is reported as missing
      When I try to create a task from that notification, without any detail
      Then the app answers 400

    Scenario: A stored default that is an archived project is a settings error, and a task created with it fails
      Given I am connected to GitHub
      And I have a GitHub notification
      And GitHub accepts to mark that notification as done
      And Todoist can list my projects, which are mirrored as contexts
      And I am connected to Todoist, with the default project being the context of the Todoist project "2222"
      And the Todoist project "2222" was archived, and is mirrored so
      And Todoist is never asked to create a project or an item
      Then the default project of my Todoist connection is reported as archived, "Project2"
      When I try to create a task from that notification, without any detail
      Then the app answers 400

  Rule: A task living in Todoist is bound through its sink item

    Background:
      Given I am connected to Todoist
      And Todoist can list my projects

    Scenario: The context sync binds a Linear task synced to Todoist before tasks were bound, and a rerun changes nothing
      Given I am connected to Linear, syncing its tasks into the project Project2, due today
      And I already have the task of that issue in the project Project2, mirrored by Todoist
      And Todoist lists these projects:
        | id   | name     | state  | parent | inbox |
        | 1111 | Inbox    | active |        | yes   |
        | 2222 | Project2 | active |        |       |
      And Todoist is never asked to create a project or an item
      When I sync the tasks of my Todoist connection, which reports no item
      Then the task of that Linear issue is bound to the context of the Todoist project "2222"
      When I remember the task of that Linear issue
      And I sync the tasks of my Todoist connection again, which reports no item
      Then the task of that Linear issue is exactly as I remembered it
