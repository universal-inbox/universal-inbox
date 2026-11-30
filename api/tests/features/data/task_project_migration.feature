Feature: A task is bound to its context by id, no longer by a project name
  The project name of a task is dropped: every task has a context. The tasks that had none are
  bound to the inbox of their task manager, and the search follows the name of the context.

  Rule: The data of before the change is migrated

    Background:
      Given the database is as it was before tasks lost their project name

    Scenario: A task bound to no context is bound to the inbox, and the others keep their context
      Given it holds my inbox "Inbox" of the Todoist project "1111"
      And it holds my context "Project2" of the Todoist project "2222"
      And it holds my task "Bound task", bound to the context "Project2"
      And it holds my task "Unbound task", bound to no context
      When the database is migrated
      Then the migrated task "Unbound task" is in the context "Inbox"
      And the migrated task "Bound task" is in the context "Project2"
      And tasks have no project column any more, and must have a context

    Scenario: The migration fails when a task has no inbox to be bound to
      Given it holds my context "Inbox" of the Todoist project "1111"
      And it holds my task "Unbound task", bound to no context
      When the database is migrated
      Then the migration fails with 'column "context_id" of relation "task" contains null values'

    Scenario: Rolling the migration back gives every task the name of its context
      Given it holds my inbox "Inbox" of the Todoist project "1111"
      And it holds my context "Project2" of the Todoist project "2222"
      And it holds my task "Bound task", bound to the context "Project2"
      And it holds my task "Unbound task", bound to no context
      When the database is migrated
      And the migration is rolled back
      Then the task "Bound task" has the project "Project2", and the task "Unbound task" the project "Inbox"
      And the database can be migrated again

  Rule: A task is searched by the current name of its context

    Scenario: Renaming a context, or moving a task to another one, changes what finds the task
      Given I am signed in
      And I am connected to Todoist
      And Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection
      And I search my tasks for "Project2"
      Then the task I find is titled "Task 2"
      When Todoist now lists these projects:
        | id   | name   | state  |
        | 1111 | Triage | active |
        | 2222 | Launch | active |
      And I sync the tasks of my Todoist connection again, which reports no item
      And I search my tasks for "Launch"
      Then the task I find is titled "Task 2"
      When I search my tasks for "Project2"
      Then I find no task
      When I search my tasks for "Triage"
      Then the task I find is titled "Release new version of Universal Inbox"
      When Todoist moves the item "1456" to the project "1111", and I sync again
      And I search my tasks for "Launch"
      Then I find no task
      When I search my tasks for "Triage"
      Then I find 2 tasks

  Rule: A context and its tasks are only deleted together

    Background:
      Given I am signed in
      And I am connected to Todoist
      And Todoist can list my projects
      And Todoist reports its items
      When I sync the tasks of my Todoist connection

    Scenario: Deleting the account deletes the tasks and their contexts
      Then my account owns tasks and contexts
      When I delete my account, confirming with my email address
      Then the app answers 200
      And no data of my account is left, nor any stored credential

    Scenario: A context that tasks are bound to cannot be removed from the database
      When the context "Project2" is removed from the database
      Then the database refuses it with 'update or delete on table "context" violates foreign key constraint "task_context_id_fkey" on table "task"'
