-- | Domain lens: per-project concept analytics + critical-path traces,
-- | driven by <repo>/minard-domain.json. All logic lives in the FFI
-- | (API/Domain.js); this module adapts it to HTTPurple.
module API.Domain (getDomainSummary, getDomainDecl, getDomainOrientation) where

import Prelude

import Control.Promise (Promise, toAffE)
import Database.DuckDB (Database)
import Effect (Effect)
import Effect.Aff (Aff)
import HTTPurple (Response, ok')
import HTTPurple.Headers (ResponseHeaders, headers)

foreign import getDomainSummaryJson_ :: Database -> Effect (Promise String)
foreign import getDomainDeclJson_ :: Database -> String -> String -> Effect (Promise String)
foreign import getDomainOrientationJson_ :: Database -> Effect (Promise String)

jsonHeaders :: ResponseHeaders
jsonHeaders = headers
  { "Content-Type": "application/json"
  , "Access-Control-Allow-Origin": "*"
  }

-- | GET /api/v2/domain/summary
getDomainSummary :: Database -> Aff Response
getDomainSummary db = do
  json <- toAffE (getDomainSummaryJson_ db)
  ok' jsonHeaders json

-- | GET /api/v2/domain/decl?name=N[&module=M] — explorer node detail:
-- | declaration + children (fields/constructors) + callers + callees.
-- | Empty module string means "resolve by unique name".
getDomainDecl :: Database -> String -> String -> Aff Response
getDomainDecl db moduleName declName = do
  json <- toAffE (getDomainDeclJson_ db moduleName declName)
  ok' jsonHeaders json

-- | GET /api/v2/domain/orientation — computed "what matters here":
-- | core modules, key interfaces, key types, periphery.
getDomainOrientation :: Database -> Aff Response
getDomainOrientation db = do
  json <- toAffE (getDomainOrientationJson_ db)
  ok' jsonHeaders json
