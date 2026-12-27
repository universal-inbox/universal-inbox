Feature: One context provider when Todoist and TickTick are both connected
  The user's contexts mirror the tree of one task manager only, the context provider: Todoist by
  default, or the one already mirrored when the second task manager connects. The other task
  manager keeps working as a task sink: its inbox is its one mirrored context, its projects
  create no context, and its tasks can go to any context, here only. Switching keeps the old
  provider's contexts, as local ones still bound to their project, and mirrors the new tree on
  the next sync. Switching back mirrors the old provider's contexts again.

  Background:
    Given I am signed in
    And TickTick has these folders:
      | id | name     |
      | f1 | Personal |
    And TickTick has these lists:
      | id | name    | folder |
      | l1 | Errands | f1     |
    And TickTick has these tasks:
      | id       | list | parent |
      | t_errand | l1   |        |
    And Todoist lists these projects:
      | id | name          | state  | parent | inbox |
      | T0 | Todoist Inbox | active |        | yes   |
      | W  | Work          | active |        |       |

  Rule: With both task managers connected, only the context provider's tree is mirrored

    Background:
      Given I am connected to Todoist
      And I am connected to TickTick, syncing its tasks

    Scenario: Todoist is the context provider by default, and TickTick only mirrors its inbox, where its tasks go
      When I sync the tasks of my Todoist connection, which reports no item
      And I sync my TickTick tasks, whatever the time since the last sync
      Then my contexts are, each with an empty note:
        | name          | project | mirrored | parent | status |
        | Todoist Inbox | T0      | yes      |        | Active |
        | Work          | W       | yes      |        | Active |
        | Inbox         | inbox   | yes      |        | Active |
      And the task of the TickTick item "t_errand" is in the context "Inbox"
      And my context provider is Todoist

    Scenario: Switching to TickTick keeps the Todoist contexts as local ones, and mirrors TickTick on the next sync
      Given I sync my TickTick tasks, whatever the time since the last sync
      When I sync the tasks of my Todoist connection, which reports no item
      And I set my context provider to TickTick
      Then the app answers 200
      And my context provider is TickTick
      When I sync my TickTick tasks, whatever the time since the last sync
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name          | project  | mirrored | parent   | status |
        | Todoist Inbox | T0       | yes      |          | Active |
        | Work          | W        | no       |          | Active |
        | Personal      | group:f1 | yes      |          | Active |
        | Errands       | l1       | yes      | Personal | Active |
        | Inbox         | inbox    | yes      |          | Active |
      And the task of the TickTick item "t_errand" is in the context "Errands"

    Scenario: Switching back to Todoist mirrors its former contexts again, with no duplicate, whatever I changed meanwhile
      Given I sync my TickTick tasks, whatever the time since the last sync
      And Todoist lists these projects:
        | id | name          | state  | parent | inbox |
        | T0 | Todoist Inbox | active |        | yes   |
        | W  | Work          | active |        |       |
        | D  | Design        | active | W      |       |
      When I sync the tasks of my Todoist connection, which reports no item
      And I set my context provider to TickTick
      And I rename my context "Design" to "Specs", and move it to the root
      And I archive my context "Work" through the API
      Then the app answers 200
      When I set my context provider to Todoist
      And Todoist now lists these projects:
        | id | name          | state  | parent | inbox |
        | T0 | Todoist Inbox | active |        | yes   |
        | W  | Work          | active |        |       |
        | D  | Design        | active | W      |       |
        | R  | Reports       | active | W      |       |
      And I sync the tasks of my Todoist connection again, which reports the item "1123" in the project "W"
      Then my contexts are, each with an empty note:
        | name          | project | mirrored | parent | status |
        | Todoist Inbox | T0      | yes      |        | Active |
        | Work          | W       | yes      |        | Active |
        | Design        | D       | yes      | Work   | Active |
        | Inbox         | inbox   | yes      |        | Active |
        | Reports       | R       | yes      | Work   | Active |
      And the task of the Todoist item "1123" is in the context "Work"

    Scenario: A former Todoist context whose project is deleted in Todoist is tombstoned, while TickTick is the context provider
      Given I sync my TickTick tasks, whatever the time since the last sync
      When I sync the tasks of my Todoist connection, which reports no item
      And I set my context provider to TickTick
      And Todoist now lists these projects:
        | id | name          | state  | parent | inbox |
        | T0 | Todoist Inbox | active |        | yes   |
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name          | project | mirrored | parent | status     |
        | Todoist Inbox | T0      | yes      |        | Active     |
        | Work          | W       | no       |        | Tombstoned |
        | Inbox         | inbox   | yes      |        | Active     |

    Scenario: A new Todoist task in the project of a former Todoist context starts in it, while TickTick is the context provider
      Given I sync my TickTick tasks, whatever the time since the last sync
      When I sync the tasks of my Todoist connection, which reports no item
      And I set my context provider to TickTick
      And I sync the tasks of my Todoist connection again, which reports the item "1123" in the project "W"
      Then the task of the Todoist item "1123" is in the context "Work"

    Scenario: After a switch to TickTick, a Linear or Slack task for a former Todoist context stays in it here, and goes to its Todoist project
      Given I sync my TickTick tasks, whatever the time since the last sync
      When I sync the tasks of my Todoist connection, which reports no item
      And I set my context provider to TickTick
      Then a Linear or Slack task for the context "Work" starts in it, and goes to the Todoist project "W"

    Scenario: Disconnecting the context provider and connecting it again moves nothing, and a new top-level context is local meanwhile
      Given I set my context provider to TickTick
      And I sync my TickTick tasks, whatever the time since the last sync
      When my TickTick connection is disconnected
      And I sync the tasks of my Todoist connection, which reports no item
      And I create the context "Home"
      Then the app answers 201
      When my TickTick connection is connected again
      And I sync my TickTick tasks, whatever the time since the last sync
      Then my contexts are, each with an empty note:
        | name          | project  | mirrored | parent   | status |
        | Todoist Inbox | T0       | yes      |          | Active |
        | Personal      | group:f1 | yes      |          | Active |
        | Errands       | l1       | yes      | Personal | Active |
        | Inbox         | inbox    | yes      |          | Active |
        | Home          |          | no       |          | Active |
      And my context provider is TickTick

    Scenario: A task of the other task manager goes to any context here, and is never moved upstream
      Given I sync my TickTick tasks, whatever the time since the last sync
      And TickTick is never asked to update a task
      When I sync the tasks of my Todoist connection, which reports no item
      And I move the task of the TickTick item "t_errand" to my context "Work"
      Then the app answers 200
      And the task of the TickTick item "t_errand" is in the context "Work"
      When I sync my TickTick tasks, whatever the time since the last sync
      Then the task of the TickTick item "t_errand" is in the context "Work"

    Scenario: A task of the other task manager cannot go to an archived context, nor to another user's
      Given another user is signed in
      And I sync my TickTick tasks, whatever the time since the last sync
      When I sync the tasks of my Todoist connection, which reports no item
      And the context "Work" becomes archived
      And I move the task of the TickTick item "t_errand" to my context "Work"
      Then the app answers 400
      When I move the task of the TickTick item "t_errand" to a context of that other user
      Then the app answers 400
      And the task of the TickTick item "t_errand" is in the context "Inbox"

    Scenario: A Todoist task goes to a context here, while its connection fails, when TickTick is the context provider
      Given I set my context provider to TickTick
      And I sync my TickTick tasks, whatever the time since the last sync
      When I sync the tasks of my Todoist connection, which reports the item "1123" in the project "T0"
      And my Todoist connection is failing
      And I move the task of the Todoist item "1123" to my context "Errands"
      Then the app answers 200
      And the task of the Todoist item "1123" is in the context "Errands"

    Scenario: A Linear or Slack task for a TickTick list starts in the TickTick inbox, as TickTick only mirrors its inbox
      Given I sync my TickTick tasks, whatever the time since the last sync
      When I sync the tasks of my Todoist connection, which reports no item
      Then a Linear or Slack task for the TickTick list "l1" starts in the context "Inbox"
      When my TickTick connection is disconnected
      Then a Linear or Slack task for the TickTick list "l1" fails, as a default that no longer exists

    Scenario: A new top-level context is local while the context provider's connection is paused
      Given I set my context provider to TickTick
      And my TickTick connection is paused
      When I create the context "Home"
      Then the app answers 201
      And the context I created is named "Home", at the root, and local

    Scenario: A new top-level context is created in the context provider, whatever the default task manager
      Given I set my context provider to TickTick
      And I set my default task manager to Todoist
      And TickTick creates the list "Home" at the root as "l9", once
      When I create the context "Home"
      Then the app answers 201
      And the context I created is named "Home", at the root, and bound to the TickTick list "l9"

    Scenario: A TickTick folder is refused while Todoist is the context provider
      Given TickTick is never asked to create a folder
      When I remember my contexts
      And I create the TickTick folder "Trips"
      Then the app answers 409, with the message "Folders are TickTick folders, and TickTick isn’t your context provider. Create a context instead."
      And my contexts are exactly as I remembered them

    Scenario: A TickTick folder is created at the root of TickTick as the context provider, whatever the default task manager
      Given I set my context provider to TickTick
      And I set my default task manager to Todoist
      And TickTick creates the folder "Trips" as "f9", once
      When I create the TickTick folder "Trips"
      Then the app answers 201
      And the context I created is named "Trips", at the root, stored, and bound to the TickTick folder "f9"

    Scenario Outline: <provider> cannot be the context provider
      When I set my context provider to <provider>
      Then the app answers 400

      Examples:
        | provider |
        | Slack    |
        | Linear   |

  Rule: The task manager mirrored first stays the context provider

    Scenario: TickTick, mirrored before Todoist connects, stays the context provider
      Given I am connected to TickTick, syncing its tasks
      And I sync my TickTick tasks, whatever the time since the last sync
      And I am connected to Todoist
      When I sync the tasks of my Todoist connection, which reports no item
      Then my contexts are, each with an empty note:
        | name          | project  | mirrored | parent   | status |
        | Todoist Inbox | T0       | yes      |          | Active |
        | Personal      | group:f1 | yes      |          | Active |
        | Errands       | l1       | yes      | Personal | Active |
        | Inbox         | inbox    | yes      |          | Active |
      And my context provider is TickTick

    Scenario: With one task manager only, no context provider is set
      Given I am connected to TickTick, syncing its tasks
      When I sync my TickTick tasks, whatever the time since the last sync
      Then I have no context provider set
