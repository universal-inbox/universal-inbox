Feature: Todoist subtasks nest under their parent
  Todoist owns the nesting of its tasks: a subtask is stored under the task of the parent item
  it names, whatever the order of the items of a sync, and a parent that is not synced never
  drops the subtask.

  Background:
    Given I am signed in
    And I am connected to Todoist
    And Todoist can list these projects:
      | id   | name  | state  | parent | inbox |
      | 1111 | Inbox | active |        | yes   |

  Scenario: Subtasks nest under their parent, whatever the order of the items
    When I sync the tasks of my Todoist connection, which reports these items:
      | id         | parent |
      | grandchild | child  |
      | child      | parent |
      | parent     |        |
    Then the Todoist tasks are stored nested as follows:
      | task       | parent |
      | parent     |        |
      | child      | parent |
      | grandchild | child  |
    And the Todoist sync returned the tasks nested as follows:
      | task       | parent |
      | parent     |        |
      | child      | parent |
      | grandchild | child  |

  Scenario: A subtask whose parent was synced earlier nests under the stored parent
    When I sync the tasks of my Todoist connection, which reports these items:
      | id     | parent |
      | parent |        |
    And I sync the tasks of my Todoist connection again, which reports these items:
      | id    | parent |
      | child | parent |
    Then the Todoist sync brought back 1 task
    And the Todoist tasks are stored nested as follows:
      | task   | parent |
      | parent |        |
      | child  | parent |
    And the Todoist sync returned the tasks nested as follows:
      | task  | parent |
      | child | parent |

  Scenario: A subtask whose parent is not synced stays at the top, and is kept
    When I sync the tasks of my Todoist connection, which reports these items:
      | id     | parent |
      | orphan | gone   |
      | other  |        |
    Then the Todoist sync brought back 2 tasks
    And the Todoist tasks are stored nested as follows:
      | task   | parent |
      | orphan |        |
      | other  |        |
    And the Todoist sync returned the tasks nested as follows:
      | task   | parent |
      | orphan |        |
      | other  |        |

  Scenario: Moving a subtask under another parent, or to the top, is adopted by the next sync
    When I sync the tasks of my Todoist connection, which reports these items:
      | id     | parent |
      | first  |        |
      | second |        |
      | child  | first  |
    And I sync the tasks of my Todoist connection again, which reports these items:
      | id    | parent |
      | child | second |
    Then the Todoist tasks are stored nested as follows:
      | task  | parent |
      | child | second |
    And the Todoist sync returned the tasks nested as follows:
      | task  | parent |
      | child | second |
    When I sync the tasks of my Todoist connection again, which reports these items:
      | id    | parent |
      | child |        |
    Then the Todoist tasks are stored nested as follows:
      | task  | parent |
      | child |        |
    And the Todoist sync returned the tasks nested as follows:
      | task  | parent |
      | child |        |

  Scenario: The parent of a task is only written on behalf of its owner
    Given another user is signed in
    When I sync the tasks of my Todoist connection, which reports these items:
      | id     | parent |
      | first  |        |
      | second |        |
    And the task of "second" is put under the task of "first" on behalf of that other user
    Then the Todoist tasks are stored nested as follows:
      | task   | parent |
      | second |        |
    When the task of "second" is put under the task of "first" on my behalf
    Then the Todoist tasks are stored nested as follows:
      | task   | parent |
      | second | first  |
