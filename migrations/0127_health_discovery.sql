-- Read-only checks. Existing registries retain observations and pending commands.
INSERT INTO health_checks(scope,check_key,startup,scheduled,compatibility_type) VALUES
 ('tv','jackett_all',1,1,'IndexerJackettAllCheck'),
 ('movies','jackett_all',1,1,'IndexerJackettAllCheck'),
 ('tv','import_list_root',1,1,'ImportListRootFolderCheck'),
 ('movies','import_list_root',1,1,'ImportListRootFolderCheck'),
 ('movies','slack_url',1,1,'SlackUrlCheck');
